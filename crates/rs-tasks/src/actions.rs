//! What can be done to a process.

use std::{ffi::c_void, os::windows::io::AsRawHandle, path::PathBuf};

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND},
        Security::{
            GetTokenInformation, SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_QUERY,
            TokenVirtualizationAllowed, TokenVirtualizationEnabled,
        },
        System::{
            Diagnostics::Debug::{
                CloseThreadWaitChainSession, GetThreadWaitChain, MiniDumpWithDataSegs,
                MiniDumpWithFullMemory, MiniDumpWithHandleData, MiniDumpWithThreadInfo,
                MiniDumpWithUnloadedModules, MiniDumpWriteDump, OpenThreadWaitChainSession,
                WAITCHAIN_NODE_INFO, WCT_MAX_NODE_COUNT, WCT_OUT_OF_PROC_FLAG, WctStatusBlocked,
                WctThreadType,
            },
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First,
                Thread32Next,
            },
            Threading::{
                ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess,
                GetProcessAffinityMask, HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS,
                NORMAL_PRIORITY_CLASS, OpenProcess, OpenProcessToken, PROCESS_ACCESS_RIGHTS,
                PROCESS_CREATION_FLAGS, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
                PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
                PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
                PROCESS_SET_INFORMATION, PROCESS_TERMINATE, PROCESS_VM_READ,
                ProcessPowerThrottling, REALTIME_PRIORITY_CLASS, SetPriorityClass,
                SetProcessAffinityMask, SetProcessInformation, TerminateProcess,
            },
        },
        UI::WindowsAndMessaging::{IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindowAsync},
    },
    core::{BOOL, Result},
};

/// From the highest to the lowest, with the number `Process::priority` uses.
pub const PRIORITIES: [(&str, u32, PROCESS_CREATION_FLAGS); 6] = [
    ("Realtime", 6, REALTIME_PRIORITY_CLASS),
    ("High", 5, HIGH_PRIORITY_CLASS),
    ("Above normal", 4, ABOVE_NORMAL_PRIORITY_CLASS),
    ("Normal", 3, NORMAL_PRIORITY_CLASS),
    ("Below normal", 2, BELOW_NORMAL_PRIORITY_CLASS),
    ("Low", 1, IDLE_PRIORITY_CLASS),
];

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: opened by us, closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn open(pid: u32, rights: PROCESS_ACCESS_RIGHTS) -> Result<Handle> {
    // SAFETY: only numbers are passed; the handle is closed by `Drop`.
    unsafe { OpenProcess(rights, false, pid) }.map(Handle)
}

pub fn terminate(pid: u32) -> Result<()> {
    tracing::info!(pid, "ending a process");
    let process = open(pid, PROCESS_TERMINATE)?;
    // SAFETY: the handle is open.
    unsafe { TerminateProcess(process.0, 1) }
}

pub fn set_priority(pid: u32, class: PROCESS_CREATION_FLAGS) -> Result<()> {
    let process = open(pid, PROCESS_SET_INFORMATION)?;
    // SAFETY: the handle is open.
    unsafe { SetPriorityClass(process.0, class) }
}

/// Makes room for the program the user works with, such as a game. Not the lowest priority: with that
/// one, nothing would be measured while a game keeps the whole processor busy.
pub fn step_back(on: bool) -> Result<()> {
    let speed = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: if on { speed } else { 0 },
        StateMask: if on { speed } else { 0 },
    };
    let class = if on { BELOW_NORMAL_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS };
    // SAFETY: the handle of the own process is always valid; pointer and size describe `state`.
    unsafe {
        let own = GetCurrentProcess();
        SetPriorityClass(own, class)?;
        let size = size_of_val(&state) as u32;
        SetProcessInformation(own, ProcessPowerThrottling, (&raw const state).cast(), size)
    }
}

/// Slower and quieter: the slowest priority, and cores that save energy.
pub fn set_efficient(pid: u32, on: bool) -> Result<()> {
    let process = open(pid, PROCESS_SET_INFORMATION)?;
    let speed = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        // Nothing in the mask hands the decision back to Windows.
        ControlMask: if on { speed } else { 0 },
        StateMask: if on { speed } else { 0 },
    };
    let class = if on { IDLE_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS };
    // SAFETY: pointer and size describe `state`; the handle is open.
    unsafe {
        SetPriorityClass(process.0, class)?;
        let size = size_of_val(&state) as u32;
        SetProcessInformation(process.0, ProcessPowerThrottling, (&raw const state).cast(), size)
    }
}

/// The processors it may use, and all there are, one bit for each.
pub fn affinity(pid: u32) -> Result<(usize, usize)> {
    let process = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let (mut mask, mut all) = (0, 0);
    // SAFETY: valid out-pointers; the handle is open.
    unsafe { GetProcessAffinityMask(process.0, &mut mask, &mut all)? };
    Ok((mask, all))
}

pub fn set_affinity(pid: u32, mask: usize) -> Result<()> {
    let process = open(pid, PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION)?;
    // SAFETY: the handle is open.
    unsafe { SetProcessAffinityMask(process.0, mask) }
}

/// Writes the whole memory of a process to a file in the temporary folder.
pub fn dump(pid: u32, name: &str) -> anyhow::Result<PathBuf> {
    let process = open(pid, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ)?;
    let stem = name.trim_end_matches(".exe").trim_end_matches(".EXE");
    let folder = std::env::temp_dir();
    let mut number = 1;
    let (path, file) = loop {
        let suffix = if number == 1 { String::new() } else { format!(" ({number})") };
        let path = folder.join(format!("{stem}{suffix}.DMP"));
        match std::fs::File::create_new(&path) {
            Ok(file) => break (path, file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => number += 1,
            Err(error) => return Err(error.into()),
        }
    };
    let kind = MiniDumpWithFullMemory
        | MiniDumpWithHandleData
        | MiniDumpWithDataSegs
        | MiniDumpWithUnloadedModules
        | MiniDumpWithThreadInfo;
    let target = HANDLE(file.as_raw_handle());
    // SAFETY: both handles are open during the call.
    let result = unsafe { MiniDumpWriteDump(process.0, pid, target, kind, None, None, None) };
    if let Err(error) = result {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(error.into());
    }
    Ok(path)
}

pub fn threads_of(pid: u32) -> Vec<u32> {
    let mut found = Vec::new();
    let mut entry =
        THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
    // SAFETY: the handle is closed by `Drop`; the entry has its size set.
    unsafe {
        let Ok(list) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) else { return found };
        let list = Handle(list);
        let mut more = Thread32First(list.0, &mut entry);
        while more.is_ok() {
            if entry.th32OwnerProcessID == pid {
                found.push(entry.th32ThreadID);
            }
            more = Thread32Next(list.0, &mut entry);
        }
    }
    found
}

/// Which programs keep this one waiting: one line for each blocked thread.
pub fn wait_chain(threads: &[u32], name_of: impl Fn(u32) -> String) -> Vec<String> {
    let mut lines = Vec::new();
    // SAFETY: a session without a callback answers at once. It is closed at the end.
    let session = unsafe { OpenThreadWaitChainSession(Default::default(), None) };
    if session.is_null() {
        return lines;
    }
    for &thread in threads {
        let mut nodes = [WAITCHAIN_NODE_INFO::default(); WCT_MAX_NODE_COUNT as usize];
        let mut count = nodes.len() as u32;
        let mut cycle = BOOL::default();
        // SAFETY: the array comes with its length, and the other pointers are valid.
        let result = unsafe {
            let flags = WCT_OUT_OF_PROC_FLAG;
            let nodes = nodes.as_mut_ptr();
            GetThreadWaitChain(session, None, flags, thread, &mut count, nodes, &mut cycle)
        };
        let nodes = &nodes[..(count as usize).min(nodes.len())];
        if result.is_err() || nodes.first().is_none_or(|n| n.ObjectStatus != WctStatusBlocked) {
            continue;
        }
        let waits_for = nodes.iter().skip(1).filter(|node| node.ObjectType == WctThreadType);
        // SAFETY: the kind of the node says that this view of the union is the right one.
        let chain: Vec<String> = waits_for
            .map(|node| unsafe { node.Anonymous.ThreadObject })
            .filter(|next| next.ProcessId != 0)
            .map(|next| {
                format!(
                    "{} ({}), thread {}",
                    name_of(next.ProcessId),
                    next.ProcessId,
                    next.ThreadId
                )
            })
            .collect();
        if !chain.is_empty() {
            let end = if cycle.as_bool() { ", in a circle: they will wait forever" } else { "" };
            lines.push(format!("Thread {thread} waits for {}{end}", chain.join(", then ")));
        }
    }
    // SAFETY: opened above, closed once.
    unsafe { CloseThreadWaitChainSession(session) };
    lines
}

/// Whether old programs may write to a copy of protected folders. `None` if they cannot.
pub fn virtualization(pid: u32) -> Option<bool> {
    let process = open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
    let mut token = HANDLE::default();
    // SAFETY: a valid out-pointer; the handle is closed by `Drop`.
    unsafe { OpenProcessToken(process.0, TOKEN_QUERY, &mut token) }.ok()?;
    let token = Handle(token);
    let read = |kind| {
        let (mut value, mut size) = (0u32, 0);
        let out: *mut c_void = (&raw mut value).cast();
        // SAFETY: pointer and size describe `value`.
        let result = unsafe { GetTokenInformation(token.0, kind, Some(out), 4, &mut size) };
        result.is_ok().then_some(value != 0)
    };
    read(TokenVirtualizationAllowed)?.then(|| read(TokenVirtualizationEnabled)).flatten()
}

pub fn set_virtualization(pid: u32, on: bool) -> Result<()> {
    let process = open(pid, PROCESS_QUERY_INFORMATION)?;
    let mut token = HANDLE::default();
    let value = u32::from(on);
    // SAFETY: valid pointers with their sizes; the handle is closed by `Drop`.
    unsafe {
        OpenProcessToken(process.0, TOKEN_ADJUST_DEFAULT, &mut token)?;
        let token = Handle(token);
        SetTokenInformation(token.0, TokenVirtualizationEnabled, (&raw const value).cast(), 4)
    }
}

pub fn switch_to(window: HWND) {
    // SAFETY: handles are passed by value; a stale one does nothing.
    unsafe {
        if IsIconic(window).as_bool() {
            let _ = ShowWindowAsync(window, SW_RESTORE);
        }
        let _ = SetForegroundWindow(window);
    }
}

#[cfg(test)]
mod tests {
    use std::process::{Child, Command, Stdio};

    use super::*;

    /// A program that does nothing, started and ended by the test.
    struct Guinea(Child);

    impl Guinea {
        fn start() -> Self {
            let mut command = Command::new("ping.exe");
            command.args(["-n", "30", "127.0.0.1"]).stdout(Stdio::null());
            Self(command.spawn().unwrap())
        }
    }

    impl Drop for Guinea {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn a_process_can_be_changed_and_ended() {
        let mut guinea = Guinea::start();
        let pid = guinea.0.id();
        let (mask, all) = affinity(pid).unwrap();
        assert_eq!(mask, all);
        assert!(!threads_of(pid).is_empty());
        // A living thread that waits for nobody.
        assert!(wait_chain(&threads_of(pid), |_| String::new()).is_empty());
        set_affinity(pid, 1).unwrap();
        assert_eq!(affinity(pid).unwrap().0, 1);
        let look = || {
            let sample = crate::system::Sampler::new().sample();
            sample.processes.into_iter().find(|process| process.pid == pid).unwrap()
        };
        set_efficient(pid, true).unwrap();
        assert!(look().efficient);
        set_efficient(pid, false).unwrap();
        assert!(!look().efficient);
        set_priority(pid, BELOW_NORMAL_PRIORITY_CLASS).unwrap();
        assert_eq!(look().priority, 2);
        let file = dump(pid, "rs-tasks-test.exe").unwrap();
        assert!(std::fs::metadata(&file).unwrap().len() > 100_000);
        std::fs::remove_file(file).unwrap();
        terminate(pid).unwrap();
        assert_eq!(guinea.0.wait().unwrap().code(), Some(1));
    }
}
