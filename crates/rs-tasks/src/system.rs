//! Measurements. One call to Windows returns every process at once, so nothing has to be
//! opened, and also protected processes are complete.

use std::{collections::HashMap, ffi::c_void, time::Instant};

use windows::{
    Wdk::System::{
        SystemInformation::{NtQuerySystemInformation, SYSTEM_INFORMATION_CLASS},
        Threading::{NtQueryInformationProcess, PROCESSINFOCLASS},
    },
    Win32::{
        Foundation::{CloseHandle, STATUS_INFO_LENGTH_MISMATCH},
        System::{
            ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION},
            SystemInformation::GetTickCount64,
            Threading::{
                ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, GR_GDIOBJECTS,
                GR_USEROBJECTS, GetGuiResources, GetPriorityClass, GetProcessInformation,
                HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, OpenProcess,
                PROCESS_CREATION_FLAGS, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
                PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
                PROCESS_QUERY_LIMITED_INFORMATION, ProcessPowerThrottling, REALTIME_PRIORITY_CLASS,
            },
        },
    },
};

use crate::devices::{DiskLoad, Disks, GpuLoad, Gpus, NetworkLoad, Networks};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Process {
    pub pid: u32,
    pub parent: u32,
    /// With the file extension.
    pub name: String,
    /// Together with the id, unique since the computer started.
    pub created: i64,
    /// Percent of the whole processor.
    pub cpu: f32,
    pub gpu: f32,
    /// Such as "GPU 0 - 3D".
    pub engine: String,
    /// Bytes on the graphics card.
    pub gpu_memory: u64,
    /// Private bytes that are in memory, the number Windows shows.
    pub memory: u64,
    /// Bytes per second, read and written, and over the network.
    pub disk: u64,
    pub network: u64,
    pub threads: u32,
    pub handles: u32,
    pub session: u32,
    /// All of its threads are stopped, as Windows does with Store apps nobody looks at.
    pub suspended: bool,
    pub efficient: bool,
    /// 1 to 6 as Windows shows it, or 0 if it does not tell.
    pub priority: u32,
    pub counts: Counts,
}

/// Numbers that only grow, or that few people look at.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Counts {
    /// In units of 100 nanoseconds.
    pub cpu_time: i64,
    pub received: u64,
    pub sent: u64,
    /// From and to the disk.
    pub read: u64,
    pub written: u64,
    /// Of every kind, not only on the disk.
    pub reads: u64,
    pub writes: u64,
    pub working_set: u64,
    pub peak_working_set: u64,
    pub commit: u64,
    pub paged_pool: u64,
    pub nonpaged_pool: u64,
    pub faults: u32,
    pub gdi: u32,
    pub user: u32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Totals {
    /// Percent.
    pub cpu: f32,
    /// The part of `cpu` spent in Windows itself.
    pub kernel: f32,
    pub cores: Vec<f32>,
    /// Of the speed the processor is sold with, in percent.
    pub speed: f32,
    pub memory: Memory,
    pub disks: Vec<DiskLoad>,
    pub networks: Vec<NetworkLoad>,
    pub gpus: Vec<GpuLoad>,
    pub threads: u32,
    pub handles: u32,
    pub uptime: u64,
}

impl Totals {
    /// The busiest one of each kind.
    pub fn disk(&self) -> f32 {
        self.disks.iter().map(|disk| disk.active).fold(0.0, f32::max)
    }

    /// Of the fastest connection, in percent.
    pub fn network(&self) -> f32 {
        self.networks.iter().map(NetworkLoad::share).fold(0.0, f32::max)
    }

    pub fn gpu(&self) -> Option<f32> {
        self.gpus.iter().map(|gpu| gpu.busiest().1).reduce(f32::max)
    }
}

/// In bytes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Memory {
    pub total: u64,
    pub available: u64,
    pub modified: u64,
    pub standby: u64,
    pub free: u64,
    pub compressed: u64,
    pub commit_used: u64,
    pub commit_limit: u64,
    pub paged_pool: u64,
    pub nonpaged_pool: u64,
}

impl Memory {
    pub fn used(&self) -> u64 {
        self.total - self.available.min(self.total)
    }

    pub fn cached(&self) -> u64 {
        self.modified + self.standby
    }
}

#[derive(Debug, Clone, Default)]
pub struct Sample {
    pub processes: Vec<Process>,
    pub totals: Totals,
}

/// The documented and undocumented fields of `SYSTEM_PROCESS_INFORMATION`, unchanged since
/// Windows 7.
#[repr(C)]
struct RawProcess {
    next: u32,
    threads: u32,
    private_working_set: i64,
    hard_faults: u32,
    peak_threads: u32,
    cycles: u64,
    created: i64,
    user: i64,
    kernel: i64,
    name_bytes: u16,
    name_capacity: u16,
    name: *const u16,
    priority: i32,
    pid: usize,
    parent: usize,
    handles: u32,
    session: u32,
    key: usize,
    virtual_sizes: [usize; 2],
    faults: u32,
    /// Peak working set, working set, four quotas, two page file sizes, private bytes.
    sizes: [usize; 9],
    /// Read, write, other.
    operations: [i64; 3],
    transferred: [i64; 3],
}

/// `SYSTEM_THREAD_INFORMATION`. As many as `RawProcess::threads` follow each process.
#[repr(C)]
struct RawThread {
    times: [i64; 3],
    waited: u32,
    start: usize,
    process: usize,
    thread: usize,
    priority: i32,
    base_priority: i32,
    switches: u32,
    state: u32,
    wait_reason: u32,
}

/// `PROCESS_DISK_COUNTERS`, which follow the threads since Windows 10. Unlike the operations in
/// `RawProcess`, these really went to a disk, and not only to a pipe or the cache.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RawDisk {
    read: u64,
    written: u64,
    reads: u64,
    writes: u64,
    flushes: u64,
}

/// `SYSTEM_MEMORY_LIST_INFORMATION`, in pages.
#[repr(C)]
#[derive(Default)]
struct RawLists {
    zero: usize,
    free: usize,
    modified: usize,
    modified_no_write: usize,
    bad: usize,
    standby: [usize; 8],
    repurposed: [usize; 8],
    modified_page_file: usize,
}

/// `SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION`
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RawCore {
    idle: i64,
    /// Includes idle time.
    kernel: i64,
    user: i64,
    dpc: i64,
    interrupt: i64,
    interrupts: u32,
}

const PROCESSES: SYSTEM_INFORMATION_CLASS = SYSTEM_INFORMATION_CLASS(5);
const CORES: SYSTEM_INFORMATION_CLASS = SYSTEM_INFORMATION_CLASS(8);
const MEMORY_LISTS: SYSTEM_INFORMATION_CLASS = SYSTEM_INFORMATION_CLASS(80);

/// What the next measurement is compared with.
struct Before {
    at: Instant,
    processes: HashMap<(u32, i64), Counts>,
    cores: Vec<RawCore>,
}

pub struct Sampler {
    buffer: Vec<u64>,
    before: Option<Before>,
    disks: Disks,
    networks: Networks,
    gpus: Gpus,
}

impl Sampler {
    pub fn new() -> Self {
        Self {
            buffer: vec![0; 64 * 1024],
            before: None,
            disks: Disks::open(),
            networks: Networks::default(),
            gpus: Gpus::open(),
        }
    }

    fn raw(&mut self) -> Vec<Process> {
        let mut needed = 0;
        loop {
            let size = (self.buffer.len() * 8) as u32;
            // SAFETY: pointer and size describe the buffer, which is aligned to 8 bytes.
            let status = unsafe {
                let data = self.buffer.as_mut_ptr().cast::<c_void>();
                NtQuerySystemInformation(PROCESSES, data, size, &mut needed)
            };
            if status == STATUS_INFO_LENGTH_MISMATCH {
                // More processes may start before the next attempt.
                self.buffer.resize((needed as usize / 8).max(self.buffer.len()) + 8 * 1024, 0);
                continue;
            }
            if status.is_err() {
                tracing::error!(?status, "cannot list the processes");
                return Vec::new();
            }
            break;
        }
        let mut processes = Vec::new();
        let mut at = self.buffer.as_ptr().cast::<u8>();
        loop {
            // SAFETY: Windows built a list inside the buffer: each entry says how far the next
            // one is, and names point into the same buffer.
            let raw = unsafe { &*at.cast::<RawProcess>() };
            let name = if raw.name.is_null() {
                "System Idle Process".to_owned()
            } else {
                // SAFETY: as above; the length is in bytes.
                String::from_utf16_lossy(unsafe {
                    std::slice::from_raw_parts(raw.name, raw.name_bytes as usize / 2)
                })
            };
            // SAFETY: the threads follow directly, and Windows counted them.
            let threads = unsafe {
                std::slice::from_raw_parts(
                    at.add(size_of::<RawProcess>()).cast::<RawThread>(),
                    raw.threads as usize,
                )
            };
            // Waiting, because somebody suspended it.
            let suspended = !threads.is_empty()
                && threads.iter().all(|thread| thread.state == 5 && thread.wait_reason == 5);
            let offset = size_of::<RawProcess>() + size_of_val(threads);
            let end = if raw.next == 0 {
                (self.buffer.as_ptr() as usize + needed as usize).saturating_sub(at as usize)
            } else {
                raw.next as usize
            };
            let disk = if offset + size_of::<RawDisk>() <= end {
                // SAFETY: still inside the entry, and as aligned as the entry itself.
                unsafe { *at.add(offset).cast::<RawDisk>() }
            } else {
                RawDisk::default()
            };
            let size = |index: usize| raw.sizes[index] as u64;
            let count = |value: i64| value.max(0) as u64;
            processes.push(Process {
                pid: raw.pid as u32,
                parent: raw.parent as u32,
                name,
                created: raw.created,
                memory: count(raw.private_working_set),
                threads: raw.threads,
                handles: raw.handles,
                session: raw.session,
                suspended,
                counts: Counts {
                    cpu_time: raw.user + raw.kernel,
                    read: disk.read,
                    written: disk.written,
                    reads: count(raw.operations[0]),
                    writes: count(raw.operations[1]),
                    peak_working_set: size(0),
                    working_set: size(1),
                    paged_pool: size(3),
                    nonpaged_pool: size(5),
                    commit: size(8),
                    faults: raw.faults,
                    ..Counts::default()
                },
                ..Process::default()
            });
            if raw.next == 0 {
                return processes;
            }
            // SAFETY: as above.
            at = unsafe { at.add(raw.next as usize) };
        }
    }

    pub fn sample(&mut self) -> Sample {
        let mut processes = self.raw();
        processes.iter_mut().for_each(ask);
        let cores = cores();
        let now = Instant::now();
        let seconds = self.before.as_ref().map(|before| (now - before.at).as_secs_f64().max(0.001));

        let mut totals = Totals {
            memory: memory(),
            threads: processes.iter().map(|process| process.threads).sum(),
            handles: processes.iter().map(|process| process.handles).sum(),
            // SAFETY: no pointers are passed.
            uptime: unsafe { GetTickCount64() } / 1000,
            disks: self.disks.read(seconds),
            networks: self.networks.read(seconds),
            ..Totals::default()
        };
        let compressed = processes.iter().find(|process| process.name == "Memory Compression");
        totals.memory.compressed = compressed.map_or(0, |process| process.counts.working_set);
        let known = processes.iter().map(|p| ((p.pid, p.created), p.counts)).collect();
        if let (Some(before), Some(seconds)) = (&self.before, seconds) {
            let rate = |now: u64, before: u64| (now.saturating_sub(before) as f64 / seconds) as u64;
            let loads: Vec<(f32, f32)> =
                cores.iter().zip(&before.cores).map(|(n, b)| busy(n, b)).collect();
            let count = loads.len().max(1) as f32;
            totals.cpu = loads.iter().map(|load| load.0).sum::<f32>() / count;
            totals.kernel = loads.iter().map(|load| load.1).sum::<f32>() / count;
            totals.cores = loads.into_iter().map(|load| load.0).collect();
            // In units of 100 nanoseconds, over all cores.
            let available = seconds * 1e7 * cores.len().max(1) as f64;
            for process in &mut processes {
                // One that has just started: everything it has done, it did now.
                let old = before.processes.get(&(process.pid, process.created)).copied();
                let (new, old) = (&process.counts, old.unwrap_or_default());
                let time = (new.cpu_time - old.cpu_time).max(0) as f64;
                process.cpu = (100.0 * time / available) as f32;
                process.disk = rate(new.read + new.written, old.read + old.written);
                process.network = rate(new.received + new.sent, old.received + old.sent);
            }
        }
        let by_process = self.gpus.read();
        totals.speed = self.gpus.processor_speed;
        for process in &mut processes {
            if let Some(load) = by_process.get(&process.pid) {
                process.gpu = load.percent.min(100.0);
                process.engine.clone_from(&load.engine);
                process.gpu_memory = load.memory;
            }
        }
        totals.gpus = std::mem::take(&mut self.gpus.loads);
        processes.retain(|process| process.pid != 0);
        self.before = Some(Before { at: now, processes: known, cores });
        Sample { processes, totals }
    }
}

/// What the big list does not contain. Protected processes keep some of it to themselves.
fn ask(process: &mut Process) {
    const NETWORK_COUNTERS: PROCESSINFOCLASS = PROCESSINFOCLASS(114);
    if process.pid <= 4 {
        return;
    }
    // SAFETY: the handle is ours and closed once; every pointer comes with its size.
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process.pid) else {
            return;
        };
        let mut bytes = [0u64; 2];
        let mut length = 0;
        let size = size_of_val(&bytes) as u32;
        let out = bytes.as_mut_ptr().cast();
        if NtQueryInformationProcess(handle, NETWORK_COUNTERS, out, size, &mut length).is_ok() {
            [process.counts.received, process.counts.sent] = bytes;
        }
        process.priority = match PROCESS_CREATION_FLAGS(GetPriorityClass(handle)) {
            IDLE_PRIORITY_CLASS => 1,
            BELOW_NORMAL_PRIORITY_CLASS => 2,
            NORMAL_PRIORITY_CLASS => 3,
            ABOVE_NORMAL_PRIORITY_CLASS => 4,
            HIGH_PRIORITY_CLASS => 5,
            REALTIME_PRIORITY_CLASS => 6,
            _ => 0,
        };
        let mut throttling = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ..Default::default()
        };
        let size = size_of_val(&throttling) as u32;
        let out = (&raw mut throttling).cast();
        let known = GetProcessInformation(handle, ProcessPowerThrottling, out, size).is_ok();
        let slowed = throttling.StateMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED != 0;
        process.efficient = known && slowed && process.priority == 1;
        process.counts.gdi = GetGuiResources(handle, GR_GDIOBJECTS);
        process.counts.user = GetGuiResources(handle, GR_USEROBJECTS);
        let _ = CloseHandle(handle);
    }
}

/// All in percent: how busy, and how busy with Windows itself.
fn busy(now: &RawCore, before: &RawCore) -> (f32, f32) {
    let idle = (now.idle - before.idle) as f32;
    let total = ((now.kernel + now.user) - (before.kernel + before.user)) as f32;
    if total <= 0.0 {
        return (0.0, 0.0);
    }
    let kernel = (now.kernel - before.kernel) as f32 - idle;
    let percent = |part: f32| (100.0 * part / total).clamp(0.0, 100.0);
    (percent(total - idle), percent(kernel))
}

fn cores() -> Vec<RawCore> {
    let mut cores = vec![RawCore::default(); 256];
    let mut length = 0;
    // SAFETY: pointer and size describe the array.
    let status = unsafe {
        let size = size_of_val(cores.as_slice()) as u32;
        NtQuerySystemInformation(CORES, cores.as_mut_ptr().cast(), size, &mut length)
    };
    cores.truncate(if status.is_ok() { length as usize / size_of::<RawCore>() } else { 0 });
    cores
}

fn memory() -> Memory {
    let mut info = PERFORMANCE_INFORMATION::default();
    let mut lists = RawLists::default();
    let mut length = 0;
    let size = size_of::<PERFORMANCE_INFORMATION>() as u32;
    // SAFETY: both structures come with their size.
    let known = unsafe {
        if let Err(error) = GetPerformanceInfo(&mut info, size) {
            tracing::error!(%error, "cannot measure the memory");
        }
        let size = size_of::<RawLists>() as u32;
        NtQuerySystemInformation(MEMORY_LISTS, (&raw mut lists).cast(), size, &mut length).is_ok()
    };
    let bytes = |pages: usize| pages as u64 * info.PageSize as u64;
    let available = bytes(info.PhysicalAvailable);
    let (standby, free) = if known {
        (bytes(lists.standby.iter().sum()), bytes(lists.zero + lists.free))
    } else {
        let cache = bytes(info.SystemCache).min(available);
        (cache, available - cache)
    };
    Memory {
        total: bytes(info.PhysicalTotal),
        available,
        modified: bytes(lists.modified),
        standby,
        free,
        compressed: 0,
        commit_used: bytes(info.CommitTotal),
        commit_limit: bytes(info.CommitLimit),
        paged_pool: bytes(info.KernelPaged),
        nonpaged_pool: bytes(info.KernelNonpaged),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_structure_has_the_size_windows_uses() {
        assert_eq!(size_of::<RawProcess>(), 256);
        assert_eq!(std::mem::offset_of!(RawProcess, name), 64);
        assert_eq!(std::mem::offset_of!(RawProcess, pid), 80);
        assert_eq!(size_of::<RawCore>(), 48);
        assert_eq!(size_of::<RawThread>(), 80);
        assert_eq!(std::mem::offset_of!(RawThread, state), 68);
        assert_eq!(size_of::<RawLists>(), 176);
    }

    #[test]
    fn only_what_reaches_the_disk_counts() {
        let written = |sampler: &mut Sampler| {
            let sample = sampler.sample();
            let me = sample.processes.into_iter().find(|p| p.pid == std::process::id());
            me.unwrap().counts.written
        };
        let mut sampler = Sampler::new();
        let before = written(&mut sampler);
        let path = std::env::temp_dir().join(format!("rs-tasks-disk-{}", std::process::id()));
        let mut file = std::fs::File::create(&path).unwrap();
        std::io::Write::write_all(&mut file, &vec![7; 6 << 20]).unwrap();
        file.sync_all().unwrap();
        drop(file);
        std::fs::remove_file(path).unwrap();
        let more = written(&mut sampler) - before;
        assert!((5 << 20..64 << 20).contains(&more), "{more}");
    }

    #[test]
    fn this_test_is_a_process() {
        let mut sampler = Sampler::new();
        sampler.sample();
        // Something to measure.
        let started = Instant::now();
        let mut number = 1u64;
        while started.elapsed().as_millis() < 300 {
            number = std::hint::black_box(number.wrapping_mul(31).wrapping_add(7));
        }
        let sample = sampler.sample();
        let me = sample.processes.iter().find(|p| p.pid == std::process::id()).unwrap();
        assert!(me.cpu > 0.5 && me.cpu <= 100.0, "{me:?}");
        assert!(me.memory > 500_000 && me.threads >= 1 && me.name.ends_with(".exe"), "{me:?}");
        let totals = &sample.totals;
        assert!((0.0..=100.0).contains(&totals.cpu) && totals.cpu > 0.0);
        let memory = &totals.memory;
        assert!(memory.used() > 0 && memory.used() < memory.total && !totals.cores.is_empty());
        // Between two looks at the memory a little of it moves.
        let parts = memory.standby + memory.free;
        assert!(parts.abs_diff(memory.available) < memory.total / 20, "{memory:?}");
        assert!(totals.kernel <= totals.cpu + 0.1);
        assert!(me.priority > 0 && me.counts.working_set >= me.memory && !me.suspended);
        assert!(sample.processes.iter().any(|p| p.name == "System"));
    }
}
