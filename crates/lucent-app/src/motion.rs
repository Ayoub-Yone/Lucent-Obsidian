//! Windows' « Effets d'animation » (Accessibility > Visual effects): off = reduced motion. Read at most every 2 s.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};

static REDUCED: AtomicBool = AtomicBool::new(false);
static READ_AT: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
thread_local! {
    static TEST_REDUCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Keep the test's motion preference local to this thread, even when tests run in parallel.
#[cfg(test)]
pub fn with_reduced_motion<T>(reduced: bool, f: impl FnOnce() -> T) -> T {
    struct Reset(Option<bool>);
    impl Drop for Reset {
        fn drop(&mut self) { TEST_REDUCED.set(self.0); }
    }
    let _reset = Reset(TEST_REDUCED.replace(Some(reduced)));
    f()
}

/// True when the user turned animations off: no magnification, genie, switch or scroll glide
/// (the glass bulge has its own switch).
pub fn reduced() -> bool {
    #[cfg(test)]
    if let Some(value) = TEST_REDUCED.get() { return value; }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    if now.saturating_sub(READ_AT.load(Ordering::Relaxed)) > 2000 {
        READ_AT.store(now, Ordering::Relaxed);
        let mut on = windows::core::BOOL(1);
        // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL into `on`.
        let ok = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) }.is_ok();
        REDUCED.store(ok && !on.as_bool(), Ordering::Relaxed);
    }
    REDUCED.load(Ordering::Relaxed)
}
