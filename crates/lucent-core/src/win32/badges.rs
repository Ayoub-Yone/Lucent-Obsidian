//! Taskbar badges (a chat app's unread count), read from Explorer's own taskbar buttons.
//!
//! An app hands its badge to `ITaskbarList3::SetOverlayIcon`, which looks up the `Shell_TrayWnd` window and the
//! `TaskbandHWND` property on it. While Lucent's tray host is the one found, that property has to be there too
//! (`tray_host` copies it), or every app is told the taskbar does not exist. Explorer then keeps the badge on its button
//! even while the taskbar is hidden, and shows the badge's description to screen readers: that text is what is read here.
//! Only buttons are read, never a window's content.

use std::collections::HashMap;
use std::time::Duration;

use once_cell::sync::Lazy;
use parking_lot::Mutex;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, TreeScope_Descendants, UIA_AutomationIdPropertyId, UIA_ClassNamePropertyId, UIA_HelpTextPropertyId,
};
use windows::Win32::UI::WindowsAndMessaging::FindWindowExW;
use windows::core::w;

use super::{apps_enum, taskbar};

const POLL: Duration = Duration::from_millis(1500);

/// An app with a badge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Badge {
    /// Its executable, or `shell:AppsFolder\<AUMID>` for a packaged or web app.
    pub app: String,
    /// 0 = something is unread, no number given.
    pub count: u32,
}

static BADGES: Lazy<Mutex<Vec<Badge>>> = Lazy::new(|| Mutex::new(Vec::new()));

/// The badges of the last look.
pub fn current() -> Vec<Badge> {
    BADGES.lock().clone()
}

/// What a badge's description says is unread: a count, 0 for « something », None for anything else (a presence light, a
/// progress, « No Notifications »).
fn unread(app_id: &str, description: &str) -> Option<u32> {
    let text = description.trim().to_lowercase();
    let about_messages = ["unread", "notification", "message", "mention", "mail"].iter().any(|w| text.contains(w));
    let digits: String = text.chars().skip_while(|c| !c.is_ascii_digit()).take_while(char::is_ascii_digit).collect();
    if let Ok(n) = digits.parse::<u32>() {
        if !about_messages && digits != text {
            return None;
        }
        // Discord describes its badges by their place in its own list, one less than the number drawn on them.
        let n = if app_id.to_lowercase().contains("discord") { n.saturating_add(1) } else { n };
        return (n > 0).then_some(n);
    }
    (about_messages && !text.starts_with("no ")).then_some(0)
}

/// `(app id, description)` of every button of Explorer's main taskbar.
fn buttons(uia: &IUIAutomation, tray: HWND) -> windows::core::Result<Vec<(String, String)>> {
    unsafe {
        let bridge = FindWindowExW(Some(tray), None, w!("Windows.UI.Composition.DesktopWindowContentBridge"), None)?;
        let class = VARIANT::from("Taskbar.TaskListButtonAutomationPeer");
        let is_button = uia.CreatePropertyCondition(UIA_ClassNamePropertyId, &class)?;
        let cache = uia.CreateCacheRequest()?;
        cache.AddProperty(UIA_AutomationIdPropertyId)?;
        cache.AddProperty(UIA_HelpTextPropertyId)?;
        let found = uia.ElementFromHandle(bridge)?.FindAllBuildCache(TreeScope_Descendants, &is_button, &cache)?;
        let mut out = Vec::new();
        for i in 0..found.Length()? {
            let button = found.GetElement(i)?;
            let id = button.CachedAutomationId()?.to_string();
            if let Some(id) = id.strip_prefix("Appid: ") {
                out.push((id.to_string(), button.CachedHelpText()?.to_string()));
            }
        }
        Ok(out)
    }
}

/// Start reading. Its own thread: a hung Explorer holds nothing else up.
pub fn start() {
    let _ = std::thread::Builder::new().name("lucent-badges".into()).spawn(|| {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let Ok(uia) = (unsafe { CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }) else { return };
        let mut apps: HashMap<String, String> = HashMap::new();
        loop {
            std::thread::sleep(POLL);
            if super::dock::gaming() {
                continue;
            }
            let read = taskbar::primary().filter(|_| taskbar::replaced()).and_then(|tray| buttons(&uia, tray).ok()).unwrap_or_default();
            let badges = read
                .into_iter()
                .filter_map(|(id, text)| {
                    let count = unread(&id, &text)?;
                    let app = apps.entry(id).or_insert_with_key(|id| apps_enum::app_of_taskbar_id(id)).clone();
                    Some(Badge { app, count })
                })
                .collect();
            *BADGES.lock() = badges;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_badge_is_read_from_its_description() {
        let discord = |text| unread("com.squirrel.Discord.Discord", text);
        assert_eq!(discord("Unread messages"), Some(0));
        assert_eq!((discord("0 notifications"), discord("4 notifications"), discord("9 notifications")), (Some(1), Some(5), Some(10)));
        assert_eq!((discord("No Notifications"), discord("")), (None, None));
        let other = |text| unread("Some.App", text);
        assert_eq!((other("3 unread messages"), other("You have 12 new mails"), other("7")), (Some(3), Some(12), Some(7)));
        assert_eq!((other("0 notifications"), other("Available"), other("50% done"), other("Meeting at 3:00")), (None, None, None, None));
    }

    /// Live check on this PC's taskbar.
    #[test]
    #[ignore]
    fn live_taskbar_buttons() {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let uia: IUIAutomation = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.unwrap();
        let t = std::time::Instant::now();
        let all = buttons(&uia, taskbar::primary().unwrap()).unwrap();
        println!("read {} buttons in {:?}", all.len(), t.elapsed());
        for (id, text) in &all {
            println!("{id} -> {} : {text:?} = {:?}", apps_enum::app_of_taskbar_id(id), unread(id, text));
        }
        assert!(!all.is_empty());
    }
}
