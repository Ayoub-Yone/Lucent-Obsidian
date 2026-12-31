//! Windows' « Effets d'animation » (Accessibility > Visual effects): off = reduced motion. Read at most every 2 s.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};

static REDUCED: AtomicBool = AtomicBool::new(false);
static READ_AT: AtomicU64 = AtomicU64::new(0);

/// True when the user turned animations off: no magnification, genie, switch or scroll glide
/// (the glass bulge has its own switch).
pub fn reduced() -> bool {
    // Tests run the same on every PC (a build server has the animations off).
    if cfg!(test) {
        return false;
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    if now.saturating_sub(READ_AT.load(Ordering::Relaxed)) > 2000 {
        READ_AT.store(now, Ordering::Relaxed);
        #[cfg(windows)]
        let mut on = windows::core::BOOL(1);
        // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL into `on`.
        #[cfg(windows)]
        let ok = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) }.is_ok();
        // Plasma's « Animation speed » at its end: instant.
        #[cfg(not(windows))]
        REDUCED.store(lucent_core::win32::proc::kde("kdeglobals", "KDE", "AnimationDurationFactor").and_then(|v| v.trim().parse::<f64>().ok()) == Some(0.0), Ordering::Relaxed);
        #[cfg(windows)]
        REDUCED.store(ok && !on.as_bool(), Ordering::Relaxed);
    }
    REDUCED.load(Ordering::Relaxed)
}
