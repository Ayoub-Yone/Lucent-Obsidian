//! Working-set trimming primitives (« Libérer la RAM », the host's own trims). The scheduling around them (when to
//! trim, postponed while the dock is in use) stays with each app.

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
use windows::Win32::System::Memory::{SETPROCESSWORKINGSETSIZEEX_FLAGS, SetProcessWorkingSetSizeEx};
use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA};

/// Release this process's unused physical pages back to Windows.
pub fn trim_own_working_set() -> bool {
    // (SIZE_T)-1 for both limits asks the memory manager to empty the working set. The pseudo
    // handle from GetCurrentProcess already carries PROCESS_SET_QUOTA; no quota-limit flags apply.
    unsafe { SetProcessWorkingSetSizeEx(GetCurrentProcess(), usize::MAX, usize::MAX, SETPROCESSWORKINGSETSIZEEX_FLAGS(0)).is_ok() }
}

/// « Mode jeu »: Windows' efficiency mode for this process (EcoQoS, the leaf in Task Manager), below-normal CPU priority
/// and very low memory priority (its pages are the first to leave RAM), then the working set emptied. `false` undoes it.
pub fn set_quiet(on: bool) {
    use windows::Win32::System::Threading::{
        BELOW_NORMAL_PRIORITY_CLASS, MEMORY_PRIORITY_INFORMATION, MEMORY_PRIORITY_NORMAL, MEMORY_PRIORITY_VERY_LOW, NORMAL_PRIORITY_CLASS,
        PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE, ProcessMemoryPriority,
        ProcessPowerThrottling, SetPriorityClass, SetProcessInformation,
    };
    unsafe {
        let me = GetCurrentProcess();
        let throttle = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: if on { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
        };
        let _ = SetProcessInformation(me, ProcessPowerThrottling, &throttle as *const _ as *const _, std::mem::size_of_val(&throttle) as u32);
        let mem = MEMORY_PRIORITY_INFORMATION { MemoryPriority: if on { MEMORY_PRIORITY_VERY_LOW } else { MEMORY_PRIORITY_NORMAL } };
        let _ = SetProcessInformation(me, ProcessMemoryPriority, &mem as *const _ as *const _, std::mem::size_of_val(&mem) as u32);
        let _ = SetPriorityClass(me, if on { BELOW_NORMAL_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS });
    }
    if on {
        trim_own_working_set();
        trim_child_working_sets();
    }
}

/// Keep a low-level input hook thread (`WH_MOUSE_LL` / `WH_KEYBOARD_LL`) responsive under 100% CPU,
/// RAM pressure or Game Mode (`set_quiet`): Windows routes every OS pointer/key event synchronously
/// through it, so throttling or starving this thread makes the system cursor stutter at a few FPS.
pub fn prioritize_input_hook_thread() -> bool {
    use windows::Win32::System::Threading::{
        GetCurrentThread, MEMORY_PRIORITY_INFORMATION, MEMORY_PRIORITY_NORMAL, SetThreadInformation, SetThreadPriority,
        THREAD_POWER_THROTTLING_CURRENT_VERSION, THREAD_POWER_THROTTLING_EXECUTION_SPEED, THREAD_POWER_THROTTLING_STATE,
        THREAD_PRIORITY_HIGHEST, ThreadMemoryPriority, ThreadPowerThrottling,
    };
    unsafe {
        let me = GetCurrentThread();
        let throttle = THREAD_POWER_THROTTLING_STATE {
            Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: 0,
        };
        let _ = SetThreadInformation(me, ThreadPowerThrottling, &throttle as *const _ as *const _, std::mem::size_of_val(&throttle) as u32);
        let mem = MEMORY_PRIORITY_INFORMATION { MemoryPriority: MEMORY_PRIORITY_NORMAL };
        let _ = SetThreadInformation(me, ThreadMemoryPriority, &mem as *const _ as *const _, std::mem::size_of_val(&mem) as u32);
        SetThreadPriority(me, THREAD_PRIORITY_HIGHEST).is_ok()
    }
}

/// `(pid, parent pid)` of every running process.
fn process_table() -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                out.push((entry.th32ProcessID, entry.th32ParentProcessID));
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }
    out
}

/// All transitive children of `root` in a `(pid, parent)` table.
pub fn descendants(table: &[(u32, u32)], root: u32) -> Vec<u32> {
    let mut found: Vec<u32> = Vec::new();
    let mut frontier = vec![root];
    while let Some(parent) = frontier.pop() {
        for &(pid, ppid) in table {
            if ppid == parent && pid != root && pid != 0 && !found.contains(&pid) {
                found.push(pid);
                frontier.push(pid);
            }
        }
    }
    found
}

/// Trim the WebView2 process tree hosted by this process. Returns how many were trimmed.
pub fn trim_child_working_sets() -> usize {
    let children = descendants(&process_table(), unsafe { GetCurrentProcessId() });
    let mut trimmed = 0;
    for pid in children {
        unsafe {
            if let Ok(handle) = OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                if EmptyWorkingSet(handle).is_ok() {
                    trimmed += 1;
                }
                let _ = CloseHandle(handle);
            }
        }
    }
    trimmed
}

/// « Libérer la RAM »: trim every process this user may open, except the foreground app (a game
/// would stutter while its pages fault back). Pages go to the standby list, so nothing is lost.
/// Returns the physical memory freed in bytes.
pub fn trim_all_working_sets() -> u64 {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let avail = || {
        let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        unsafe { GlobalMemoryStatusEx(&mut m) }.map(|_| m.ullAvailPhys).unwrap_or(0)
    };
    let before = avail();
    let mut foreground = 0u32;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut foreground)) };
    for (pid, _) in process_table() {
        if pid <= 4 || pid == foreground {
            continue;
        }
        unsafe {
            if let Ok(handle) = OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                let _ = EmptyWorkingSet(handle);
                let _ = CloseHandle(handle);
            }
        }
    }
    trim_own_working_set();
    avail().saturating_sub(before)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descendants_follow_the_whole_tree() {
        let table = [(10, 1), (11, 10), (12, 10), (13, 11), (20, 2), (21, 20), (10, 10)];
        let mut found = descendants(&table, 10);
        found.sort_unstable();
        assert_eq!(found, vec![11, 12, 13]);
        assert!(descendants(&table, 99).is_empty());
    }

    #[test]
    fn descendants_survive_pid_cycles() {
        // Recycled pids can make a stale parent link point "forward"; must not loop forever.
        let table = [(5, 6), (6, 5)];
        assert_eq!(descendants(&table, 5), vec![6]);
    }

    #[test]
    fn trimming_this_process_succeeds() {
        assert!(trim_own_working_set());
    }

    #[test]
    fn prioritizing_an_input_hook_thread_succeeds() {
        assert!(std::thread::spawn(prioritize_input_hook_thread).join().unwrap());
    }
}
