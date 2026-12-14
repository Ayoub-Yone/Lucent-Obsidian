//! Login startup belongs to the current user. The dock runs with ordinary interactive privileges.
use lucent_core::storage::settings::{LaunchMethod, Settings};
use LaunchMethod::{Registry, TaskScheduler};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, HLOCAL, LocalFree};
use windows::Win32::System::TaskScheduler::{IExecAction, ITaskDefinition, ITaskService, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, Interface, PWSTR, Result as WinResult, w};

type Method = Option<LaunchMethod>;

const RUN: windows::core::PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");

fn has_run_entry() -> WinResult<bool> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_ANY, RegGetValueW};
    for name in [w!("LucentObsidian"), w!("LucentOptimized")] {
        match unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, name, RRF_RT_ANY, None, None, Some(&mut 0)) } {
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => continue,
            code => return code.ok().map(|_| true),
        }
    }
    Ok(false)
}

fn initial_method(existing_db: bool, existing_run: bool) -> LaunchMethod {
    if existing_db || existing_run { Registry } else { TaskScheduler }
}

pub fn load(db: &lucent_core::storage::db::Db, existing_db: bool) -> Result<(Settings, bool), String> {
    if let Some(s) = Settings::try_load(db)? {
        return Ok((s, false));
    }
    // An older release can already own a Run value even if its setup wizard never saved settings.
    let method = initial_method(existing_db, has_run_entry().map_err(|e| e.to_string())?);
    let settings = Settings { launch_method: method, ..Settings::default() };
    settings.save(db)?;
    Ok((settings, method == TaskScheduler))
}

pub fn selected(s: &Settings) -> Method {
    s.launch_at_login.then_some(s.launch_method)
}

fn change(old: Method, new: Method, mut set: impl FnMut(LaunchMethod, bool) -> Result<(), String>) -> Result<(), String> {
    let Some(target) = new else {
        // Clear stale entries first so a failed switch-off leaves the previous choice intact.
        let active = old.unwrap_or(Registry);
        let other = if active == Registry { TaskScheduler } else { Registry };
        // An unavailable scheduler must not block turning off the registry fallback.
        if let Err(e) = set(other, false) {
            if active == TaskScheduler { return Err(e); }
            eprintln!("lucent-obsidian: inactive task cleanup: {e}");
        }
        return set(active, false);
    };
    set(target, true)?;
    let other = if target == Registry { TaskScheduler } else { Registry };
    if let Err(e) = set(other, false) {
        if other == TaskScheduler && old != Some(TaskScheduler) {
            eprintln!("lucent-obsidian: inactive task cleanup: {e}");
            return Ok(());
        }
        if old != new {
            set(target, false).map_err(|rollback| format!("{e} (rollback: {rollback})"))?;
        }
        return Err(e);
    }
    Ok(())
}

fn set(method: LaunchMethod, on: bool, startup: bool) -> Result<(), String> {
    let exe = if on { Some(std::env::current_exe().map_err(|e| e.to_string())?) } else { None };
    match method {
        Registry => registry(exe.as_deref()),
        TaskScheduler => task(exe.as_deref(), startup),
    }.map_err(|e| format!("{method:?}: {e}"))
}

pub fn apply(old: Method, new: Method) -> Result<(), String> {
    change(old, new, |method, on| set(method, on, false))
}

// Only a new installation has no previous choice to retain when creation is denied.
fn refresh(current: Method, fresh: bool, mut update: impl FnMut(LaunchMethod, bool) -> Result<(), String>) -> Result<bool, String> {
    if current == Some(TaskScheduler) {
        match update(TaskScheduler, true) {
            Ok(()) => update(Registry, false)?,
            Err(e) if fresh => {
                eprintln!("lucent-obsidian: startup task unavailable: {e}");
                update(Registry, true)?;
                return Ok(true);
            }
            Err(e) => return Err(e),
        }
    } else {
        change(current, current, update)?;
    }
    Ok(false)
}

pub type Startup = std::thread::JoinHandle<Result<bool, String>>;

/// Never put a Task Scheduler RPC on the path to the dock's first frame.
pub fn start(s: &Settings, fresh: bool) -> Startup {
    let current = selected(s);
    std::thread::spawn(move || refresh(current, fresh, |method, on| set(method, on, true)))
}

fn registry(exe: Option<&std::path::Path>) -> WinResult<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW};
    let run = RUN;
    let name = w!("LucentObsidian");
    unsafe {
        let delete = |value| match RegDeleteKeyValueW(HKEY_CURRENT_USER, run, value) {
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(()),
            code => code.ok(),
        };
        delete(w!("LucentOptimized"))?;
        if let Some(path) = exe {
            let text: Vec<u16> = [34].into_iter().chain(path.as_os_str().encode_wide()).chain([34, 0]).collect();
            RegSetKeyValueW(HKEY_CURRENT_USER, run, name, REG_SZ.0, Some(text.as_ptr().cast()), (text.len() * 2) as u32).ok()
        } else {
            delete(name)
        }
    }
}

// The SID stays stable across account renames and distinguishes users sharing a PC.
fn user_sid() -> WinResult<String> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{Authorization::ConvertSidToStringSidW, GetTokenInformation, SECURITY_MAX_SID_SIZE, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    #[repr(C)]
    struct Buffer(TOKEN_USER, [u8; SECURITY_MAX_SID_SIZE as usize]);
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let mut info = Buffer(TOKEN_USER::default(), [0; SECURITY_MAX_SID_SIZE as usize]);
        let result = GetTokenInformation(token, TokenUser, Some((&raw mut info).cast()), size_of::<Buffer>() as u32, &mut 0);
        let _ = CloseHandle(token);
        result?;
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(info.0.User.Sid, &mut text)?;
        let sid = String::from_utf16_lossy(text.as_wide());
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        Ok(sid)
    }
}

fn task_xml(sid: &str, exe: &str) -> String {
    let exe = exe.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    format!(r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers><LogonTrigger><UserId>{sid}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="User"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="User"><Exec><Command>{exe}</Command></Exec></Actions>
</Task>"#)
}

fn scheduler(f: impl FnOnce(&ITaskService) -> WinResult<()>) -> WinResult<()> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
    unsafe {
        let initialized = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let result = (|| {
            let service: ITaskService = CoCreateInstance(&windows::Win32::System::TaskScheduler::TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
            let empty = VARIANT::default();
            service.Connect(&empty, &empty, &empty, &empty)?;
            f(&service)
        })();
        if initialized { CoUninitialize(); }
        result
    }
}

fn action_path(definition: &ITaskDefinition) -> WinResult<String> {
    unsafe {
        let action: IExecAction = definition.Actions()?.get_Item(1)?.cast()?;
        let mut path = BSTR::new();
        action.Path(&mut path)?;
        Ok(path.to_string())
    }
}

pub fn remove_task() -> WinResult<()> {
    task(None, false)
}

fn task(exe: Option<&std::path::Path>, startup: bool) -> WinResult<()> {
    let sid = user_sid()?;
    let name = BSTR::from(format!("Lucent Obsidian Startup {sid}"));
    scheduler(|service| unsafe {
        let root = service.GetFolder(&BSTR::from("\\"))?;
        let Some(exe) = exe else {
            return match root.DeleteTask(&name, 0) {
                Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Ok(()),
                result => result,
            };
        };
        let path = exe.to_string_lossy();
        // A manual launch must not undo a user's Disable in Task Scheduler.
        if startup && let Ok(existing) = root.GetTask(&name) {
            if !existing.Enabled()?.as_bool() || action_path(&existing.Definition()?)? == path {
                return Ok(());
            }
        }
        let xml = BSTR::from(task_xml(&sid, &path));
        let empty = VARIANT::default();
        root.RegisterTask(&name, &xml, TASK_CREATE_OR_UPDATE.0, &empty, &empty, TASK_LOGON_INTERACTIVE_TOKEN, &empty)?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lucent_core::storage::settings::LaunchMethod::{Registry, TaskScheduler};

    #[test]
    fn missing_settings_alone_does_not_mean_a_fresh_install() {
        assert_eq!(initial_method(false, false), TaskScheduler);
        assert_eq!(initial_method(false, true), Registry);
        assert_eq!(initial_method(true, false), Registry);
        assert_eq!(initial_method(true, true), Registry);
    }

    #[test]
    fn switches_replace_the_old_entry_and_off_removes_both() {
        for (old, new) in [(Registry, TaskScheduler), (TaskScheduler, Registry)] {
            let mut entries = vec![old];
            change(Some(old), Some(new), |method, on| {
                if on { entries.push(method); } else { entries.retain(|m| *m != method); }
                assert!(!entries.is_empty());
                Ok(())
            }).unwrap();
            assert_eq!(entries, [new]);
            entries.push(old);
            change(Some(new), None, |method, on| {
                assert!(!on);
                entries.retain(|m| *m != method);
                Ok(())
            }).unwrap();
            assert!(entries.is_empty());
        }
    }

    #[test]
    fn failed_creation_or_cleanup_keeps_previous_entry() {
        for fail in [TaskScheduler, Registry] {
            let mut entries = vec![Registry];
            let result = change(Some(Registry), Some(TaskScheduler), |method, on| {
                if method == fail { return Err("denied".to_owned()); }
                if on { entries.push(method); } else { entries.retain(|m| *m != method); }
                Ok(())
            });
            assert!(result.is_err());
            assert_eq!(entries, [Registry]);
        }
    }

    #[test]
    fn registry_still_works_when_the_scheduler_is_unavailable() {
        let mut entry = false;
        let mut set = |method, on| {
            if method == TaskScheduler { return Err("service disabled".into()); }
            entry = on;
            Ok(())
        };
        change(None, Some(Registry), &mut set).unwrap();
        refresh(Some(Registry), false, &mut set).unwrap();
        change(Some(Registry), None, &mut set).unwrap();
        assert!(!entry);
    }

    #[test]
    fn only_a_fresh_install_can_fall_back_after_a_scheduler_failure() {
        for fresh in [false, true] {
            let mut registry = false;
            let result = refresh(Some(TaskScheduler), fresh, |method, on| {
                if method == TaskScheduler { return Err("unavailable".into()); }
                registry = on;
                Ok(())
            });
            assert_eq!(registry, fresh);
            assert_eq!(result.is_ok(), fresh);
        }
    }

    #[test]
    fn scheduler_accepts_the_current_users_definition_without_registering_it() {
        use windows::Win32::System::TaskScheduler::ILogonTrigger;
        use windows::core::Interface;
        let sid = user_sid().unwrap();
        assert!(sid.starts_with("S-1-"));
        let exe = r"C:\Program Files\A & B\测试.exe";
        scheduler(|service| unsafe {
            let definition = service.NewTask(0)?;
            definition.SetXmlText(&task_xml(&sid, exe).into())?;
            let trigger: ILogonTrigger = definition.Triggers()?.get_Item(1)?.cast()?;
            let mut user = windows::core::BSTR::new();
            trigger.UserId(&mut user)?;
            // Windows resolves a SID to the account name when importing a definition.
            let account = user.to_string();
            assert!(account == sid || account.rsplit('\\').next().unwrap().eq_ignore_ascii_case(&service.ConnectedUser()?.to_string()));
            let mut principal = BSTR::new();
            definition.Principal()?.UserId(&mut principal)?;
            assert_eq!(principal, user);
            let settings = definition.Settings()?;
            let mut flag = windows::Win32::Foundation::VARIANT_BOOL::default();
            settings.DisallowStartIfOnBatteries(&mut flag)?;
            assert!(!flag.as_bool());
            settings.StopIfGoingOnBatteries(&mut flag)?;
            assert!(!flag.as_bool());
            let mut limit = BSTR::new();
            settings.ExecutionTimeLimit(&mut limit)?;
            assert_eq!(limit.to_string(), "PT0S");
            assert_eq!(action_path(&definition)?, exe);
            Ok(())
        }).unwrap();
    }
}
