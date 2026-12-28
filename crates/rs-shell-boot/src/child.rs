//! Starting a component inside the job and noticing its exit without polling.

use std::{ffi::c_void, path::Path, sync::Arc};

use rs_ipc::handle::Handle;
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, WPARAM},
        System::Threading::{
            CREATE_SUSPENDED, CreateProcessW, DeleteProcThreadAttributeList,
            EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE,
            InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
            PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION,
            RegisterWaitForSingleObject, STARTUPINFOEXW, TerminateProcess, UnregisterWaitEx,
            UpdateProcThreadAttribute, WT_EXECUTEONLYONCE,
        },
        UI::WindowsAndMessaging::PostMessageW,
    },
    core::{HSTRING, PCWSTR, PWSTR},
};

use crate::job::Job;

pub struct Child {
    pid: u32,
    /// Declared before `process`: the wait must end before the handle it watches closes.
    _wait: ExitWait,
    process: Arc<Handle>,
}

impl Child {
    /// Starts `exe` as a member of `job`. When it exits, `message` is posted to `window` with
    /// the process id in `wParam`.
    pub fn spawn(
        exe: &Path,
        args: &[&str],
        job: &Job,
        window: HWND,
        message: u32,
    ) -> windows::core::Result<Self> {
        let (pid, process) = Self::create(exe, args, job, PROCESS_CREATION_FLAGS(0))?;
        Self::watch(pid, process, window, message)
    }

    /// Virus scanners look at a program when it starts for the first time after a sign-in, and
    /// only then: reading the file does not help. So this starts it and ends it before it has
    /// done anything.
    pub fn rehearse(exe: &Path, job: &Job) -> windows::core::Result<()> {
        let (_, process) = Self::create(exe, &[], job, CREATE_SUSPENDED)?;
        // SAFETY: the handle is valid and has full access, because we created the process.
        unsafe { TerminateProcess(process.raw(), 0) }
    }

    /// Only starts it. This can take a while, and any thread can do it.
    pub fn create(
        exe: &Path,
        args: &[&str],
        job: &Job,
        flags: PROCESS_CREATION_FLAGS,
    ) -> windows::core::Result<(u32, Handle)> {
        // The arguments are our own switches and pipe names: no quotes or backslash runs that
        // would need escaping.
        let mut command = format!("\"{}\"", exe.display());
        for arg in args {
            command += &format!(" \"{arg}\"");
        }
        let mut command: Vec<u16> = command.encode_utf16().chain([0]).collect();

        // Joining through the attribute list means the process never runs outside the job.
        let jobs = [job.handle().raw()];
        let mut attributes = AttributeList::with_jobs(&jobs)?;
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.lpAttributeList = attributes.pointer();
        let mut info = PROCESS_INFORMATION::default();
        // SAFETY: `command` is a mutable NUL-terminated buffer. `startup` is a STARTUPINFOEXW, as
        // EXTENDED_STARTUPINFO_PRESENT promises, and its attribute list outlives the call. On
        // success both returned handles are ours.
        unsafe {
            CreateProcessW(
                &HSTRING::from(exe),
                Some(PWSTR(command.as_mut_ptr())),
                None,
                None,
                false,
                EXTENDED_STARTUPINFO_PRESENT | flags,
                None,
                PCWSTR::null(),
                &startup.StartupInfo,
                &mut info,
            )?;
            drop(Handle::from_raw(info.hThread));
            Ok((info.dwProcessId, Handle::from_raw(info.hProcess)))
        }
    }

    /// Only waits for the end of a process that somebody else has started.
    pub fn watch(
        pid: u32,
        process: Handle,
        window: HWND,
        message: u32,
    ) -> windows::core::Result<Self> {
        let process = Arc::new(process);
        let wait = ExitWait::new(&process, window, message, pid)?;
        Ok(Self { pid, _wait: wait, process })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn process(&self) -> &Arc<Handle> {
        &self.process
    }

    pub fn exit_code(&self) -> Option<u32> {
        let mut code = 0;
        // SAFETY: the handle is valid and `code` is a valid out-pointer.
        unsafe { GetExitCodeProcess(self.process.raw(), &mut code) }.ok().map(|()| code)
    }

    pub fn kill(&self) {
        // SAFETY: the handle is valid and has full access, because we created the process.
        if let Err(error) = unsafe { TerminateProcess(self.process.raw(), 1) } {
            tracing::warn!(%error, pid = self.pid, "could not kill the process");
        }
    }
}

struct AttributeList {
    /// `usize` elements give the alignment the opaque structure needs.
    storage: Vec<usize>,
}

impl AttributeList {
    /// `jobs` must outlive the list, which stores a pointer to it.
    fn with_jobs(jobs: &[HANDLE]) -> windows::core::Result<Self> {
        let mut size = 0;
        // SAFETY: the documented way to ask for the size; it always "fails" and only writes it.
        let _ = unsafe { InitializeProcThreadAttributeList(None, 1, None, &mut size) };
        let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
        let pointer = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr().cast());
        // SAFETY: `storage` has the requested size. Wrapping it in `Self` only after successful
        // initialization makes `Drop` correct on every path.
        let list = unsafe {
            InitializeProcThreadAttributeList(Some(pointer), 1, None, &mut size)?;
            Self { storage }
        };
        // SAFETY: the list has room for one attribute; pointer and size describe `jobs`.
        unsafe {
            UpdateProcThreadAttribute(
                pointer,
                0,
                PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                Some(jobs.as_ptr().cast()),
                size_of_val(jobs),
                None,
                None,
            )?;
        }
        Ok(list)
    }

    fn pointer(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        LPPROC_THREAD_ATTRIBUTE_LIST(self.storage.as_mut_ptr().cast())
    }
}

impl Drop for AttributeList {
    fn drop(&mut self) {
        let pointer = self.pointer();
        // SAFETY: the list was initialized in `with_jobs`.
        unsafe { DeleteProcThreadAttributeList(pointer) };
    }
}

struct ExitNotice {
    /// An `HWND` as an integer, because the notice crosses threads.
    window: isize,
    message: u32,
    pid: u32,
}

/// A thread-pool wait on a process handle.
struct ExitWait {
    wait: HANDLE,
    notice: *mut ExitNotice,
}

impl ExitWait {
    fn new(process: &Handle, window: HWND, message: u32, pid: u32) -> windows::core::Result<Self> {
        let notice =
            Box::into_raw(Box::new(ExitNotice { window: window.0 as isize, message, pid }));
        let mut wait = HANDLE::default();
        // SAFETY: `notice` stays allocated until `Drop` has unregistered the wait. The process
        // handle outlives the wait because of the field order in `Child`.
        let registered = unsafe {
            RegisterWaitForSingleObject(
                &mut wait,
                process.raw(),
                Some(on_exit),
                Some(notice.cast()),
                INFINITE,
                WT_EXECUTEONLYONCE,
            )
        };
        if let Err(error) = registered {
            // SAFETY: registration failed, so nothing else refers to the allocation.
            drop(unsafe { Box::from_raw(notice) });
            return Err(error);
        }
        Ok(Self { wait, notice })
    }
}

impl Drop for ExitWait {
    fn drop(&mut self) {
        // SAFETY: INVALID_HANDLE_VALUE makes the call wait for a running callback, which never
        // blocks. After it nothing refers to `notice`.
        unsafe {
            if let Err(error) = UnregisterWaitEx(self.wait, Some(INVALID_HANDLE_VALUE)) {
                // Leak the notice: a callback might still use it.
                tracing::warn!(%error, "UnregisterWaitEx failed");
                return;
            }
            drop(Box::from_raw(self.notice));
        }
    }
}

unsafe extern "system" fn on_exit(context: *mut c_void, _timed_out: u8) {
    // SAFETY: `context` is the `ExitNotice` registered in `ExitWait::new`, still alive because
    // `Drop` waits for this callback. PostMessageW may be called from any thread.
    unsafe {
        let notice = &*context.cast::<ExitNotice>();
        let window = HWND(notice.window as *mut c_void);
        let _ = PostMessageW(Some(window), notice.message, WPARAM(notice.pid as usize), LPARAM(0));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use windows::Win32::System::{
        JobObjects::IsProcessInJob,
        Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject},
    };

    use super::*;

    fn in_job(pid: u32, job: &Job) -> bool {
        let mut result = windows::core::BOOL(0);
        // SAFETY: the opened handle is ours; all pointers are valid for the calls.
        unsafe {
            let raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).unwrap();
            let process = Handle::from_raw(raw);
            IsProcessInJob(process.raw(), Some(job.handle().raw()), &mut result).unwrap();
        }
        result.as_bool()
    }

    fn is_running(pid: u32) -> bool {
        // SAFETY: the opened handle is ours. 259 is STILL_ACTIVE.
        unsafe {
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).is_ok_and(|raw| {
                let process = Handle::from_raw(raw);
                let mut code = 0;
                GetExitCodeProcess(process.raw(), &mut code).is_ok() && code == 259
            })
        }
    }

    /// A component in the job starts a "game" twice: through ShellExecuteEx (what a launcher
    /// uses) and through plain CreateProcess. Closing the job must kill the component only.
    #[test]
    fn apps_started_by_a_component_survive_the_job() {
        let powershell = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let out = std::env::temp_dir().join(format!("rs-shell-job-test-{}", std::process::id()));
        let script = format!(
            "$a = Start-Process ping.exe '-n 60 127.0.0.1' -WindowStyle Hidden -PassThru; \
             $i = New-Object Diagnostics.ProcessStartInfo 'ping.exe', '-n 60 127.0.0.1'; \
             $i.UseShellExecute = $false; $i.CreateNoWindow = $true; \
             $b = [Diagnostics.Process]::Start($i); \
             Set-Content -LiteralPath '{0}.tmp' ('' + $a.Id + ' ' + $b.Id); \
             Move-Item -LiteralPath '{0}.tmp' '{0}'; Start-Sleep 60",
            out.display()
        );

        let job = Job::new().unwrap();
        let args = ["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script];
        let component = Child::spawn(&powershell, &args, &job, HWND::default(), 0).unwrap();
        assert!(in_job(component.pid(), &job));

        let mut started = None;
        for _ in 0..200 {
            if let Ok(text) = std::fs::read_to_string(&out) {
                started = Some(text);
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = std::fs::remove_file(&out);
        let apps: Vec<u32> =
            started.unwrap().split_whitespace().map(|pid| pid.parse().unwrap()).collect();
        let joined: Vec<bool> = apps.iter().map(|&pid| in_job(pid, &job)).collect();

        drop(job); // last handle: KILL_ON_JOB_CLOSE
        // SAFETY: the process handle is valid.
        let waited = unsafe { WaitForSingleObject(component.process().raw(), 5000) };
        let survived: Vec<bool> = apps.iter().map(|&pid| is_running(pid)).collect();
        for pid in &apps {
            let _ = std::process::Command::new("taskkill")
                .args(["/F", "/PID", &pid.to_string()])
                .output();
        }

        assert_eq!(waited.0, 0, "the component outlived the job");
        assert_eq!(joined, [false, false], "an app inherited the job");
        assert_eq!(survived, [true, true], "an app died with the shell");
    }
}
