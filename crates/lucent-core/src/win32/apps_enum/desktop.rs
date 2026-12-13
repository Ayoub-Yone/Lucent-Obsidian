//! Prefer the desktop's own shortcut (arguments, working directory and Explorer environment).
use super::{is_shortcut, shortcut_target_and_args};
use std::path::{Path, PathBuf};
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, CoCreateInstance, CoTaskMemFree, IDispatch, IServiceProvider,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_PublicDesktop, IShellBrowser, IShellDispatch2, IShellFolderViewDual,
    IShellWindows, KF_FLAG_DEFAULT, SHGetKnownFolderPath, SID_STopLevelBrowser, SVGIO_BACKGROUND,
    SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
};
use windows::core::{BSTR, GUID, Interface};

fn folder(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let result = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as *const _));
        result.map(PathBuf::from)
    }
}

// Ignore only known launch-source markers. Profile, mode, site and document switches matter.
fn equivalent_args(a: &str, b: &str) -> bool {
    fn useful(arg: &&str) -> bool {
        !matches!(
            *arg,
            "--source-shortcut-location=desktop"
                | "--source-shortcut-location=taskbar"
                | "/from=desktop_shortcut"
                | "/from=taskbar"
                | "--scene=desktop"
                | "--scene=taskbarpins"
        )
    }
    a.split_ascii_whitespace()
        .filter(useful)
        .eq(b.split_ascii_whitespace().filter(useful))
}

fn matches_link(exe: &str, args: &str, dest: &str, options: &str) -> bool {
    if exe.eq_ignore_ascii_case(dest) {
        return equivalent_args(args, options)
            || (exe.to_ascii_lowercase().ends_with(r"\quark.exe")
                && args.is_empty()
                && options == "--launch-from=desktopicon --brand-clouddrive");
    }
    // The two Doubao pins correspond to different modes of the same outer launcher.
    let file = Path::new(exe);
    if let Some(root) = file.parent().and_then(Path::parent) {
        let same = |relative: &str, path: &str| {
            root.join(relative)
                .to_string_lossy()
                .eq_ignore_ascii_case(path)
        };
        if same(r"app\Doubao.exe", exe) && same("Doubao.exe", dest) {
            return args.is_empty() && options.is_empty();
        }
        // The Chinese Blip shortcut runs the wrapper in this installation instead of --background.
        if same(r"bin\Blip.exe", exe) && args == "--background" {
            let script = root.join("启动中文测试版.cmd");
            return std::env::var_os("SystemRoot").is_some_and(|system| {
                PathBuf::from(system)
                    .join(r"System32\cmd.exe")
                    .to_string_lossy()
                    .eq_ignore_ascii_case(dest)
            }) && options.eq_ignore_ascii_case(&format!(r#"/c ""{}"""#, script.display()))
                && script.is_file();
        }
    }
    false
}

fn desktop_entry(target: &str) -> Option<PathBuf> {
    let (exe, args) = if is_shortcut(target) {
        shortcut_target_and_args(Path::new(target))?
    } else {
        (target.to_owned(), String::new())
    };
    if !Path::new(&exe).is_absolute() || !exe.to_ascii_lowercase().ends_with(".exe") {
        return None;
    }
    let wallpaper = exe
        .to_ascii_lowercase()
        .ends_with(r"\steamapps\common\wallpaper_engine\wallpaper64.exe")
        && args.is_empty();
    let mut found = None;
    for dir in [FOLDERID_Desktop, FOLDERID_PublicDesktop]
        .iter()
        .filter_map(folder)
    {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let ext = path.extension().unwrap_or_default();
            let matched = if ext.eq_ignore_ascii_case("lnk") {
                shortcut_target_and_args(&path)
                    .is_some_and(|(dest, options)| matches_link(&exe, &args, &dest, &options))
            } else if wallpaper && ext.eq_ignore_ascii_case("url") {
                std::fs::read_to_string(&path).is_ok_and(|s| {
                    let mut urls = s
                        .lines()
                        .filter(|line| line.trim().to_ascii_lowercase().starts_with("url="));
                    urls.next() == Some("URL=steam://rungameid/431960") && urls.next().is_none()
                })
            } else {
                false
            };
            if matched {
                // Never guess between different shortcuts, even for the same executable.
                if found.is_some() {
                    return None;
                }
                found = Some(path);
            }
        }
    }
    found
}

// Obtain the automation object of the running desktop, not an in-process Shell.Application.
fn explorer() -> windows::core::Result<IShellDispatch2> {
    unsafe {
        let shell: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
        let empty = VARIANT::default();
        let mut hwnd = 0;
        let desktop =
            shell.FindWindowSW(&empty, &empty, SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)?;
        let browser: IShellBrowser = desktop
            .cast::<IServiceProvider>()?
            .QueryService(&SID_STopLevelBrowser)?;
        let view: IDispatch = browser
            .QueryActiveShellView()?
            .GetItemObject(SVGIO_BACKGROUND)?;
        view.cast::<IShellFolderViewDual>()?.Application()?.cast()
    }
}

fn open(link: &Path) -> windows::core::Result<()> {
    let shell = explorer()?;
    let empty = VARIANT::default();
    unsafe {
        shell.ShellExecute(
            &BSTR::from(link.to_string_lossy().as_ref()),
            &empty,
            &empty,
            &empty,
            &empty,
        )
    }
}

pub(super) fn try_launch(target: &str) -> bool {
    desktop_entry(target).is_some_and(|link| open(&link).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_origin_is_not_a_browser_profile() {
        let chrome = r"C:\Apps\Chrome.exe";
        assert!(matches_link(
            chrome,
            "",
            chrome,
            "--source-shortcut-location=desktop"
        ));
        assert!(!matches_link(
            chrome,
            "",
            chrome,
            "--profile-directory=Other"
        ));
        assert!(!matches_link(chrome, "--incognito", chrome, ""));
        assert!(!matches_link(chrome, "", r"D:\Apps\Chrome.exe", ""));
        assert!(!matches_link(
            r"C:\Windows\System32\cmd.exe",
            "",
            r"C:\Windows\System32\cmd.exe",
            "/c other.cmd"
        ));
    }

    #[test]
    fn distinguish_browser_and_regular_doubao() {
        let wrapper = r"D:\Suite\Doubao.exe";
        let inner = r"D:\Suite\app\Doubao.exe";
        let flag = "--saman-browser-entry";
        assert!(matches_link(inner, "", wrapper, ""));
        assert!(!matches_link(inner, "", wrapper, flag));
        assert!(matches_link(wrapper, flag, wrapper, flag));
        assert!(!matches_link(wrapper, flag, wrapper, ""));
        assert!(!matches_link(inner, "", r"E:\Suite\Doubao.exe", ""));
    }

    #[test]
    fn taskbar_sources_can_use_the_desktop_equivalent() {
        assert!(equivalent_args("--scene=taskbarpins", "--scene=desktop"));
        assert!(equivalent_args(
            "/prometheus /fromksolaunch /from=taskbar",
            "/prometheus /fromksolaunch /from=desktop_shortcut"
        ));
        assert!(!equivalent_args("file.doc", "other.doc"));
        assert!(matches_link(
            r"D:\Quark.exe",
            "",
            r"D:\quark.exe",
            "--launch-from=desktopicon --brand-clouddrive"
        ));
    }

    #[test]
    #[ignore = "requires the interactive Windows desktop and an explicit list of test pins"]
    fn live_desktop_matching() {
        let cases: Vec<(String, Option<String>)> =
            serde_json::from_str(&std::env::var("LUCENT_DESKTOP_CASES").unwrap()).unwrap();
        let results = super::super::with_com(move || {
            explorer().expect("desktop shell");
            let mut ok = true;
            for (i, (target, expected)) in cases.iter().enumerate() {
                let start = std::time::Instant::now();
                let path = desktop_entry(target);
                let actual = path.as_ref().and_then(|p| p.file_name()?.to_str());
                eprintln!(
                    "{}: {:?} ({}ms)",
                    i + 1,
                    actual,
                    start.elapsed().as_millis()
                );
                ok &= actual == expected.as_deref();
            }
            ok
        });
        assert_eq!(results, Some(true));
    }
}
