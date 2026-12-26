//! The menu Windows itself draws for a file or a shortcut (Explorer's right-click menu), for the dock's app icons.
//!
//! It runs in a helper copy of the process (`--lucent-shell-menu <path>`): the shell extensions a menu loads live and
//! crash there, never in the dock (a third-party archiver's handler took the dock down once).

use std::sync::atomic::{AtomicUsize, Ordering};

use windows::core::{BOOL, PCSTR, PCWSTR, w};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, TRUE, WPARAM};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::{BHID_SFUIObject, CMF_NORMAL, CMINVOKECOMMANDINFO, IContextMenu, IShellItem, SHCreateItemFromParsingName};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, CreateWindowExW, DestroyMenu, DestroyWindow, DispatchMessageW, EnumThreadWindows, GetCursorPos, MSG, PM_REMOVE, SW_SHOWNOACTIVATE, ShowWindow,
    PeekMessageW, PostMessageW, SW_SHOWNORMAL, SetForegroundWindow, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_TOPALIGN, TrackPopupMenuEx,
    TranslateMessage, WM_NULL, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

/// The helper's flag: `--lucent-shell-menu <a file, a shortcut or an exe>`.
pub const FLAG: &str = "--lucent-shell-menu";
/// Longest the helper keeps pumping messages after the menu (the « Properties » sheet lives on its thread).
const KEEP_ALIVE_MS: u128 = 30_000;

/// `--lucent-shell-menu`: show the menu, then stay for the dialogs it opened. The process exit code.
pub fn run_helper(args: &[String]) -> i32 {
    let Some(path) = args.first() else { return 2 };
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    show(path);
    if com.is_ok() {
        unsafe { CoUninitialize() };
    }
    0
}

/// Debug trail when `LUCENT_SHELL_MENU_DEBUG` is set: why the menu did or did not appear.
fn note(what: &str) {
    use std::io::Write;
    if std::env::var_os("LUCENT_SHELL_MENU_DEBUG").is_none() {
        return;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(std::env::temp_dir().join("lucent-shell-menu.log")) {
        let _ = writeln!(f, "{what}");
    }
}

fn show(path: &str) {
    note(&format!("show: {path}"));
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        // A hidden topmost owner: the menu (and anything it opens) lands above the dock.
        // Off screen but shown: a window that was never shown cannot take the foreground, and a menu whose owner
        // does not own the foreground closes on its first click outside (or at once).
        let Ok(owner) = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, w!("STATIC"), w!(""), WS_POPUP, -32000, -32000, 8, 8, None, None, None, None) else {
            note("create owner: failed");
            return;
        };
        let _ = ShowWindow(owner, SW_SHOWNOACTIVATE);
        let _ = SetForegroundWindow(owner);
        let pbc: Option<&windows::Win32::System::Com::IBindCtx> = None;
        match SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(wide.as_ptr()), pbc) {
            Ok(item) => {
                note("item: ok");
                match item.BindToHandler::<_, IContextMenu>(pbc, &BHID_SFUIObject) {
                    Ok(menu) => {
                        note("context menu: ok");
                        popup(&menu, owner);
                    }
                    Err(e) => note(&format!("bind: {e:?}")),
                }
            }
            Err(e) => note(&format!("item: {e:?}")),
        }
        let _ = DestroyWindow(owner);
        // A command such as « Properties » opened a sheet on this thread: pump until it closes (or the timeout).
        pump(KEEP_ALIVE_MS);
    }
}

fn popup(menu: &IContextMenu, owner: HWND) {
    unsafe {
        let Ok(hm) = CreatePopupMenu() else { return };
        note("popup: created");
        if menu.QueryContextMenu(hm, 0, 1, 0x7FFF, CMF_NORMAL).ok().is_err() {
            let _ = DestroyMenu(hm);
            return;
        }
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        let cmd = TrackPopupMenuEx(hm, TPM_LEFTALIGN.0 | TPM_TOPALIGN.0 | TPM_RETURNCMD.0, at.x, at.y, owner, None);
        note(&format!("tracked: cmd={}", cmd.0));
        if cmd.0 != 0 {
            let info = CMINVOKECOMMANDINFO {
                cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
                fMask: 0,
                hwnd: owner,
                lpVerb: PCSTR((cmd.0 as usize - 1) as *const u8),
                lpParameters: PCSTR::null(),
                lpDirectory: PCSTR::null(),
                nShow: SW_SHOWNORMAL.0,
                dwHotKey: 0,
                hIcon: Default::default(),
            };
            let _ = menu.InvokeCommand(&info);
        }
        let _ = DestroyMenu(hm);
        let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
    }
}

/// Pump this thread's messages until it owns no window (the menu and its sheets are gone) or `ms` passed.
fn pump(ms: u128) {
    let start = std::time::Instant::now();
    let mut msg = MSG::default();
    loop {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                let _ = DispatchMessageW(&msg);
            }
        }
        if thread_windows() == 0 || start.elapsed().as_millis() > ms {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn thread_windows() -> usize {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "system" fn count(_h: HWND, _l: LPARAM) -> BOOL {
        COUNT.fetch_add(1, Ordering::SeqCst);
        TRUE
    }
    COUNT.store(0, Ordering::SeqCst);
    unsafe {
        let _ = EnumThreadWindows(GetCurrentThreadId(), Some(count), LPARAM(0));
    }
    COUNT.load(Ordering::SeqCst)
}
