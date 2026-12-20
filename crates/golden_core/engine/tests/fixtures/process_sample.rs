use windows::Win32::System::{
    ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
    Threading::{GetCurrentProcess, GetProcessHandleCount},
};

pub(super) fn record(pass: usize) {
    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    counters.cb = std::mem::size_of_val(&counters) as u32;
    let mut handles = 0;
    // SAFETY: the pseudo-handle is for this process and both outputs are
    // live stack values with the full extended counter size supplied.
    unsafe {
        let process = GetCurrentProcess();
        GetProcessMemoryInfo(process, (&raw mut counters).cast(), counters.cb).unwrap();
        GetProcessHandleCount(process, &mut handles).unwrap();
    }
    println!(
        "pass={pass} private_bytes={} working_set={} handles={handles}",
        counters.PrivateUsage, counters.WorkingSetSize
    );
}
