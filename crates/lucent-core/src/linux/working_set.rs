//! Lucent's own weight on the system.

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

/// The allocator's unused pages go back to the kernel by themselves here.
pub fn trim_own_working_set() -> bool {
    true
}

/// « Mode jeu »: Lucent steps back behind every other program. `false` undoes it as far as the system lets it.
pub fn set_quiet(on: bool) {
    for t in std::fs::read_dir("/proc/self/task").into_iter().flatten().flatten() {
        if let Some(tid) = t.file_name().to_str().and_then(|n| n.parse().ok()).and_then(rustix::process::Pid::from_raw) {
            let _ = rustix::process::setpriority_process(Some(tid), if on { 5 } else { 0 });
        }
    }
}

/// No input hook here: the compositor moves the cursor by itself.
pub fn prioritize_input_hook_thread() -> bool {
    true
}

/// « Libérer la RAM »: the kernel frees what programs need by itself, and a user may not empty other programs' memory.
pub fn trim_all_working_sets() -> u64 {
    0
}
