//! The desktop wallpaper: which picture each screen shows, changing it (`IDesktopWallpaper`, like Windows' own
//! Settings), and where the pictures offered in Settings › Wallpaper are.

use std::path::{Path, PathBuf};

use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::UI::Shell::{DesktopWallpaper, FOLDERID_Pictures, IDesktopWallpaper, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::{HSTRING, PCWSTR, PWSTR};

/// One screen: Windows' id for it, its size in px and its picture (empty: a plain colour).
#[derive(Debug, Clone, PartialEq)]
pub struct Screen {
    pub id: String,
    pub size: (u32, u32),
    pub picture: String,
}

fn taken(p: PWSTR) -> String {
    unsafe {
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const core::ffi::c_void));
        s
    }
}

fn with<T>(f: impl FnOnce(&IDesktopWallpaper) -> windows::core::Result<T>) -> Result<T, String> {
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let r = CoCreateInstance::<_, IDesktopWallpaper>(&DesktopWallpaper, None, CLSCTX_ALL).and_then(|w| f(&w));
        if com.is_ok() {
            CoUninitialize();
        }
        r.map_err(|e| e.message().to_string())
    }
}

/// The screens in the order Lucent numbers its bars: the primary one first, then from left to right.
pub fn screens() -> Result<Vec<Screen>, String> {
    with(|w| unsafe {
        let mut out = Vec::new();
        for i in 0..w.GetMonitorDevicePathCount()? {
            let id = taken(w.GetMonitorDevicePathAt(i)?);
            // A screen Windows remembers but that is unplugged has no rectangle.
            let Ok(r) = w.GetMonitorRECT(&HSTRING::from(id.as_str())) else { continue };
            let picture = w.GetWallpaper(&HSTRING::from(id.as_str())).map(taken).unwrap_or_default();
            out.push(((r.left != 0 || r.top != 0, r.left), Screen { id, size: ((r.right - r.left).unsigned_abs(), (r.bottom - r.top).unsigned_abs()), picture }));
        }
        out.sort_by_key(|(at, _)| *at);
        Ok(out.into_iter().map(|(_, s)| s).collect())
    })
}

/// `picture` on the screen `id`, or on every screen.
pub fn set(id: Option<&str>, picture: &Path) -> Result<(), String> {
    if !picture.is_file() {
        return Err("the picture is no longer there".into());
    }
    let file = HSTRING::from(picture.as_os_str());
    with(|w| unsafe {
        match id {
            Some(id) => w.SetWallpaper(&HSTRING::from(id), &file),
            None => w.SetWallpaper(PCWSTR::null(), &file),
        }
    })
}

/// No picture on any screen: the plain colour chosen in Windows.
pub fn clear() -> Result<(), String> {
    use windows::Win32::UI::WindowsAndMessaging::{SPI_SETDESKWALLPAPER, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SystemParametersInfoW};
    let mut none = [0u16];
    unsafe { SystemParametersInfoW(SPI_SETDESKWALLPAPER, 0, Some(none.as_mut_ptr().cast()), SPIF_UPDATEINIFILE | SPIF_SENDCHANGE) }.map_err(|e| e.message().to_string())
}

/// The user's own pictures: `Pictures\Lucent Wallpapers`.
pub fn folder() -> Option<PathBuf> {
    let p = unsafe { SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_DEFAULT, None) }.ok()?;
    Some(PathBuf::from(taken(p)).join("Lucent Wallpapers"))
}

/// Pictures Windows takes as a wallpaper, in `dir` and its folders, by path.
// shortcut: the first 60 of a folder, a longer list needs pages in the gallery.
pub fn pictures(dir: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, deep: u8, out: &mut Vec<PathBuf>) {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                if deep > 0 {
                    walk(&p, deep - 1, out);
                }
            } else if p.extension().is_some_and(|x| ["jpg", "jpeg", "png"].iter().any(|k| x.eq_ignore_ascii_case(k))) {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, 2, &mut out);
    out.truncate(60);
    out
}

/// The wallpapers that come with Windows.
pub fn windows_folder() -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into())).join(r"Web\Wallpaper")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pictures_are_listed_in_order_and_from_inner_folders() {
        let dir = std::env::temp_dir().join(format!("lucent-wall-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("more")).unwrap();
        for f in ["b.JPG", "a.png", "notes.txt", "more/c.jpeg"] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        let names: Vec<String> = pictures(&dir).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(names, ["a.png", "b.JPG", "c.jpeg"]);
        assert!(set(None, Path::new(r"C:\no\such\picture.png")).is_err(), "never a black desktop for a missing file");
    }

    /// Reads the real desktop, changes nothing.
    #[test]
    #[ignore = "needs a desktop"]
    fn live_screens() {
        println!("{:#?}\n{:?} {}", screens().unwrap(), folder(), pictures(&windows_folder()).len());
    }
}
