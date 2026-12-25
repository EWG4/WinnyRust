//! The job object that ties components to the supervisor.

use rs_ipc::handle::Handle;
use windows::{
    Win32::System::JobObjects::{
        CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
        JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
    },
    core::PCWSTR,
};

/// Kills its members when the last handle closes, however the supervisor ends.
///
/// Only processes the supervisor puts here are members. Programs that a component starts must
/// survive a shell crash, so both breakaway limits are set:
/// - `SILENT_BREAKAWAY_OK`: children of members never join. This is what covers
///   `ShellExecuteExW`, which has no way to pass a creation flag.
/// - `BREAKAWAY_OK`: `CREATE_BREAKAWAY_FROM_JOB` is allowed instead of failing with "access
///   denied", for code that asks explicitly.
pub struct Job(Handle);

impl Job {
    pub fn new() -> windows::core::Result<Self> {
        // SAFETY: no pointers are passed; the returned handle is ours. It is not inheritable, so
        // no other process can keep the job alive.
        let job = unsafe { Handle::from_raw(CreateJobObjectW(None, PCWSTR::null())?) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK
            | JOB_OBJECT_LIMIT_BREAKAWAY_OK
            // A crashed component ends at once instead of waiting behind an error dialog.
            | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
        // SAFETY: the pointer and size describe `limits`, the type this class requires.
        unsafe {
            SetInformationJobObject(
                job.raw(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )?;
        }
        Ok(Self(job))
    }

    pub fn handle(&self) -> &Handle {
        &self.0
    }

    pub fn terminate(&self) {
        // SAFETY: the job handle is valid while `self` lives.
        if let Err(error) = unsafe { TerminateJobObject(self.0.raw(), 1) } {
            tracing::error!(%error, "could not terminate the job");
        }
    }
}
