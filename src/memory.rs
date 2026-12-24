/// Return the current process's private Working Set RAM in megabytes.
///
/// Uses Win32 `K32GetProcessMemoryInfo` so the live footprint displayed in the
/// status bar reflects actual OS-charged memory with zero overhead.
#[cfg(target_os = "windows")]
#[must_use]
pub fn working_set_mb() -> f32 {
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // SAFETY: `counters` is fully initialized to zero with `cb` set to its exact byte size,
    // and `GetCurrentProcess` returns the pseudo-handle for this process.
    unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS = zeroed();
        counters.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) != 0 {
            counters.WorkingSetSize as f32 / (1024.0 * 1024.0)
        } else {
            0.0
        }
    }
}

#[cfg(not(target_os = "windows"))]
#[must_use]
pub fn working_set_mb() -> f32 {
    0.0
}
