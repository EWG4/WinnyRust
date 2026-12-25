//! Processor and memory use, for the optional pill.

use std::cell::Cell;

use windows::Win32::{
    Foundation::FILETIME,
    System::{
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        Threading::GetSystemTimes,
    },
};

#[derive(Default)]
pub struct Telemetry {
    /// Idle and total time at the last call.
    last: Cell<(u64, u64)>,
}

impl Telemetry {
    /// Percent since the last call, and percent of the memory in use.
    pub fn read(&self) -> (u32, u32) {
        let (mut idle, mut kernel, mut user) = Default::default();
        let mut memory =
            MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        // SAFETY: all out-pointers are valid, and the structure has its size set.
        unsafe {
            let _ = GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user));
            let _ = GlobalMemoryStatusEx(&mut memory);
        }
        let ticks =
            |time: FILETIME| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
        // Kernel time includes idle time.
        let now = (ticks(idle), ticks(kernel) + ticks(user));
        (busy(self.last.replace(now), now), memory.dwMemoryLoad)
    }
}

fn busy(before: (u64, u64), now: (u64, u64)) -> u32 {
    let (idle, total) = (now.0.saturating_sub(before.0), now.1.saturating_sub(before.1));
    if before.1 == 0 || total == 0 {
        return 0;
    }
    (100 * total.saturating_sub(idle) / total) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn use_is_measured_between_calls() {
        assert_eq!(busy((0, 0), (50, 100)), 0, "nothing to compare with yet");
        assert_eq!(busy((50, 100), (125, 200)), 25);
        assert!((1..=100).contains(&Telemetry::default().read().1));
    }
}
