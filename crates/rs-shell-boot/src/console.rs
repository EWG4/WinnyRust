//! Console output for a GUI-subsystem program.
//!
//! The binary has no console of its own, because a shell must not flash one at logon. It
//! prints to redirected output if there is any, otherwise to the console it was started from.

use std::io::Write;

use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
};

pub fn print(text: &str) {
    // SAFETY: no pointers; returns the handle value set at process start, possibly null.
    let redirected =
        unsafe { GetStdHandle(STD_OUTPUT_HANDLE) }.is_ok_and(|handle| !handle.is_invalid());
    // Output is best effort: with no console there is nobody to tell about a failure.
    if redirected {
        let _ = writeln!(std::io::stdout(), "{text}");
        return;
    }
    // SAFETY: no pointers. Fails harmlessly without a parent console or if already attached.
    let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    if let Ok(mut console) = std::fs::File::options().write(true).open("CONOUT$") {
        let _ = writeln!(console, "{text}");
    }
}
