//! Windows' dark mode (Quick Toggles « Mode sombre »): the two per-user `Personalize` values Settings › Colors
//! writes, then the `ImmersiveColorSet` broadcast that makes open apps and the shell repaint.

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_DWORD, RRF_RT_REG_DWORD, RegGetValueW, RegSetKeyValueW};
use windows::Win32::UI::WindowsAndMessaging::{HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE};
use windows::core::w;

const KEY: windows::core::PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");

/// Apps are in dark mode (None when the value is missing: a fresh profile, light).
pub fn dark() -> Option<bool> {
    let mut v = 0u32;
    let mut size = 4u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, KEY, w!("AppsUseLightTheme"), RRF_RT_REG_DWORD, None, Some(&mut v as *mut u32 as *mut _), Some(&mut size)) };
    r.is_ok().then_some(v == 0)
}

/// Windows' accent colour as `#RRGGBB` (`DWM\AccentColor`, which also follows « pick from my background »).
pub fn accent() -> Option<String> {
    let mut v = 0u32;
    let mut size = 4u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, w!(r"Software\Microsoft\Windows\DWM"), w!("AccentColor"), RRF_RT_REG_DWORD, None, Some(&mut v as *mut u32 as *mut _), Some(&mut size)) };
    r.is_ok().then(|| abgr_hex(v))
}

/// The registry's 0xAABBGGRR as `#RRGGBB`. Pure.
fn abgr_hex(v: u32) -> String {
    format!("#{:02X}{:02X}{:02X}", v & 0xFF, (v >> 8) & 0xFF, (v >> 16) & 0xFF)
}

/// Apps and the system (taskbar, Start) dark or light, like Settings' « Choose your mode ».
pub fn set_dark(on: bool) -> Result<(), String> {
    let light: u32 = u32::from(!on);
    for name in [w!("AppsUseLightTheme"), w!("SystemUsesLightTheme")] {
        let r = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, KEY, name, REG_DWORD.0, Some(&light as *const u32 as *const _), 4) };
        if r.is_err() {
            return Err(format!("color mode: {r:?}"));
        }
    }
    let topic: Vec<u16> = "ImmersiveColorSet".encode_utf16().chain([0]).collect();
    unsafe {
        let _ = SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), LPARAM(topic.as_ptr() as isize), SMTO_ABORTIFHUNG, 200, None);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn accent_is_read_as_abgr() {
        // Windows' default blue is stored as 0xFFD77800.
        assert_eq!(super::abgr_hex(0xFFD7_7800), "#0078D7");
    }
}
