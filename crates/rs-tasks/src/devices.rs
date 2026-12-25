//! How busy the disks, network adapters and graphics cards are.

use std::collections::HashMap;

use windows::{
    Wdk::Graphics::Direct3D::{
        D3DKMT_ADAPTER_PERFDATA, D3DKMT_ADAPTERINFO, D3DKMT_ENUMADAPTERS2, D3DKMT_QUERYADAPTERINFO,
        D3DKMTEnumAdapters2, D3DKMTQueryAdapterInfo, KMTQAITYPE_ADAPTERPERFDATA,
        KMTQAITYPE_ADAPTERTYPE, KMTQUERYADAPTERINFOTYPE,
    },
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        NetworkManagement::{
            IpHelper::{
                FreeMibTable, GetIfTable2, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211,
                IF_TYPE_WWANPP, IF_TYPE_WWANPP2, MIB_IF_ROW2, MIB_IF_TABLE2,
            },
            Ndis::IfOperStatusUp,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
            OPEN_EXISTING,
        },
        System::{
            IO::DeviceIoControl,
            Ioctl::{DISK_PERFORMANCE, IOCTL_DISK_PERFORMANCE},
            Performance::{
                PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W,
                PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW, PdhCloseQuery,
                PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
            },
        },
    },
    core::{HSTRING, PCWSTR, w},
};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DiskLoad {
    pub number: u32,
    /// Percent of the time it had something to do.
    pub active: f32,
    /// Bytes per second.
    pub read: u64,
    pub written: u64,
    /// Milliseconds.
    pub response: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct NetworkLoad {
    /// The locally unique id of the adapter.
    pub id: u64,
    /// Bytes per second.
    pub received: u64,
    pub sent: u64,
    /// Bits per second.
    pub speed: u64,
}

impl NetworkLoad {
    /// Percent of what the connection can do.
    fn share_of(&self, bytes: u64) -> f32 {
        if self.speed == 0 { 0.0 } else { (800.0 * bytes as f64 / self.speed as f64) as f32 }
    }

    pub fn share(&self) -> f32 {
        self.share_of(self.received.max(self.sent)).min(100.0)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GpuLoad {
    pub id: u64,
    /// Name and percent: 3D, Copy, Video Decode and so on.
    pub engines: Vec<(String, f32)>,
    /// Bytes in use.
    pub dedicated: u64,
    pub shared: u64,
    /// Degrees Celsius, if the driver tells.
    pub temperature: Option<f32>,
}

impl GpuLoad {
    pub fn busiest(&self) -> (&str, f32) {
        self.engines.iter().fold(
            ("3D", 0.0),
            |most, (name, load)| if *load > most.1 { (name, *load) } else { most },
        )
    }
}

/// An open disk or volume. Asking for no access at all needs no special rights.
pub struct Device(HANDLE);

impl Device {
    pub fn open(path: &str) -> Option<Self> {
        let path = HSTRING::from(path);
        // SAFETY: the string outlives the call; the handle is closed by `Drop`.
        let device = unsafe {
            let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
            CreateFileW(&path, 0, share, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None)
        };
        device.ok().map(Self)
    }

    /// Asks a question whose answer has the layout of `T`.
    ///
    /// # Safety
    /// Every bit pattern must be a valid `T`, and `code` must only write into it.
    pub unsafe fn ask<T: Default>(&self, code: u32, question: &[u8]) -> Option<T> {
        let mut result = T::default();
        let mut length = 0;
        // SAFETY: pointers come with their sizes; the handle is open. The rest is promised by
        // the caller.
        unsafe {
            DeviceIoControl(
                self.0,
                code,
                (!question.is_empty()).then_some(question.as_ptr().cast()),
                question.len() as u32,
                Some((&raw mut result).cast()),
                size_of::<T>() as u32,
                Some(&mut length),
                None,
            )
        }
        .ok()?;
        Some(result)
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: opened by us, closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

pub struct Disks {
    open: Vec<(u32, Device)>,
    before: Vec<DISK_PERFORMANCE>,
}

impl Disks {
    pub fn open() -> Self {
        let open = (0..32)
            .filter_map(|number| {
                Some((number, Device::open(&format!(r"\\.\PhysicalDrive{number}"))?))
            })
            .collect();
        Self { open, before: Vec::new() }
    }

    pub fn read(&mut self, seconds: Option<f64>) -> Vec<DiskLoad> {
        let now: Vec<DISK_PERFORMANCE> = self
            .open
            .iter()
            // SAFETY: this question fills in a DISK_PERFORMANCE, which is only numbers.
            .map(|(_, disk)| unsafe { disk.ask(IOCTL_DISK_PERFORMANCE, &[]) }.unwrap_or_default())
            .collect();
        let before = std::mem::replace(&mut self.before, now);
        let empty = DISK_PERFORMANCE::default();
        let pairs = self.before.iter().enumerate();
        pairs
            .zip(&self.open)
            .map(|((index, now), (number, _))| {
                let old = before.get(index).unwrap_or(&empty);
                match seconds {
                    Some(seconds) => disk_load(*number, now, old, seconds),
                    None => DiskLoad { number: *number, ..DiskLoad::default() },
                }
            })
            .collect()
    }
}

fn disk_load(
    number: u32,
    now: &DISK_PERFORMANCE,
    old: &DISK_PERFORMANCE,
    seconds: f64,
) -> DiskLoad {
    let rate = |now: i64, old: i64| ((now - old).max(0) as f64 / seconds) as u64;
    let time = (now.QueryTime - old.QueryTime).max(1) as f32;
    let idle = (now.IdleTime - old.IdleTime).max(0) as f32;
    let requests = (now.ReadCount.wrapping_sub(old.ReadCount))
        .wrapping_add(now.WriteCount.wrapping_sub(old.WriteCount));
    let waited = (now.ReadTime - old.ReadTime) + (now.WriteTime - old.WriteTime);
    let mut busy = 1.0 - idle / time;
    if now.QueueDepth == 0 {
        // Some drivers, such as those of virtual machines, count idle time wrongly. But a disk
        // cannot be busy for longer than all of its requests took together.
        busy = busy.min(waited.max(0) as f32 / time);
    }
    DiskLoad {
        number,
        active: (100.0 * busy).clamp(0.0, 100.0),
        read: rate(now.BytesRead, old.BytesRead),
        written: rate(now.BytesWritten, old.BytesWritten),
        // From units of 100 nanoseconds.
        response: if requests == 0 { 0.0 } else { waited.max(0) as f32 / 1e4 / requests as f32 },
    }
}

#[derive(Default)]
pub struct Networks {
    before: HashMap<u64, (u64, u64)>,
}

impl Networks {
    pub fn read(&mut self, seconds: Option<f64>) -> Vec<NetworkLoad> {
        let mut now = HashMap::new();
        let mut loads = Vec::new();
        for_each_adapter(|row| {
            // SAFETY: every view of the union is a plain number.
            let id = unsafe { row.InterfaceLuid.Value };
            let old = self.before.get(&id).copied().unwrap_or((row.InOctets, row.OutOctets));
            let rate = |now: u64, old: u64| {
                seconds.map_or(0, |seconds| (now.saturating_sub(old) as f64 / seconds) as u64)
            };
            loads.push(NetworkLoad {
                id,
                received: rate(row.InOctets, old.0),
                sent: rate(row.OutOctets, old.1),
                speed: row.ReceiveLinkSpeed.max(row.TransmitLinkSpeed),
            });
            now.insert(id, (row.InOctets, row.OutOctets));
        });
        self.before = now;
        loads
    }
}

/// Every connected adapter that has its own hardware. Filters and virtual switches would count
/// the same bytes again.
fn for_each_adapter(mut visit: impl FnMut(&MIB_IF_ROW2)) {
    const HARDWARE: u8 = 1;
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    // SAFETY: Windows allocates the table with `NumEntries` rows, and it is freed after reading.
    unsafe {
        if GetIfTable2(&mut table).is_err() || table.is_null() {
            return;
        }
        let rows =
            std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        let kinds = [IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211, IF_TYPE_WWANPP, IF_TYPE_WWANPP2];
        rows.iter()
            .filter(|row| {
                kinds.contains(&row.Type)
                    && row.OperStatus == IfOperStatusUp
                    && row.InterfaceAndOperStatusFlags._bitfield & HARDWARE != 0
            })
            .for_each(&mut visit);
        FreeMibTable(table.cast());
    }
}

/// Asks the kernel about a graphics card. No device is created, so no video memory is used.
pub fn ask_adapter<T: Default>(adapter: u32, kind: KMTQUERYADAPTERINFOTYPE) -> Option<T> {
    ask_adapter_with(adapter, kind, T::default())
}

fn ask_adapter_with<T>(adapter: u32, kind: KMTQUERYADAPTERINFOTYPE, mut data: T) -> Option<T> {
    let mut request = D3DKMT_QUERYADAPTERINFO {
        hAdapter: adapter,
        Type: kind,
        pPrivateDriverData: (&raw mut data).cast(),
        PrivateDriverDataSize: size_of::<T>() as u32,
    };
    // SAFETY: pointer and size describe `data`, a structure of numbers made for this question.
    unsafe { D3DKMTQueryAdapterInfo(&mut request) }.is_ok().then_some(data)
}

/// Handles and ids of all real graphics cards. The handles live until the process ends.
pub fn adapters() -> Vec<(u32, u64)> {
    const SOFTWARE: u32 = 1 << 2;
    let mut infos = [D3DKMT_ADAPTERINFO::default(); 16];
    let mut list =
        D3DKMT_ENUMADAPTERS2 { NumAdapters: infos.len() as u32, pAdapters: infos.as_mut_ptr() };
    // SAFETY: the array has as many entries as promised.
    if unsafe { D3DKMTEnumAdapters2(&mut list) }.is_err() {
        return Vec::new();
    }
    let real = infos.iter().take(list.NumAdapters as usize).filter(|info| {
        let flags: u32 = ask_adapter(info.hAdapter, KMTQAITYPE_ADAPTERTYPE).unwrap_or(0);
        flags & SOFTWARE == 0
    });
    real.map(|info| {
        let luid = info.AdapterLuid;
        (info.hAdapter, u64::from(luid.HighPart as u32) << 32 | u64::from(luid.LowPart))
    })
    .collect()
}

/// What one process does on the graphics cards.
#[derive(Debug, Clone, Default)]
pub struct GpuUse {
    pub percent: f32,
    pub engine: String,
    pub memory: u64,
}

/// Performance counters: the graphics cards, and the speed of the processor.
pub struct Gpus {
    counters: Option<Counters>,
    adapters: Vec<(u32, u64)>,
    pub loads: Vec<GpuLoad>,
    pub processor_speed: f32,
}

struct Counters {
    query: PDH_HQUERY,
    engines: Option<PDH_HCOUNTER>,
    process_memory: Option<PDH_HCOUNTER>,
    dedicated: Option<PDH_HCOUNTER>,
    shared: Option<PDH_HCOUNTER>,
    speed: Option<PDH_HCOUNTER>,
    buffer: Vec<u64>,
}

impl Counters {
    fn open() -> Option<Self> {
        let mut query = PDH_HQUERY::default();
        // SAFETY: a valid out-pointer; the query is closed by `Drop`.
        if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } != 0 {
            return None;
        }
        let add = |path: PCWSTR| {
            let mut counter = PDH_HCOUNTER::default();
            // SAFETY: a static string and a valid out-pointer. The query owns the counter.
            let result = unsafe { PdhAddEnglishCounterW(query, path, 0, &mut counter) };
            (result == 0).then_some(counter)
        };
        let counters = Self {
            query,
            engines: add(w!("\\GPU Engine(*)\\Utilization Percentage")),
            process_memory: add(w!("\\GPU Process Memory(*)\\Dedicated Usage")),
            dedicated: add(w!("\\GPU Adapter Memory(*)\\Dedicated Usage")),
            shared: add(w!("\\GPU Adapter Memory(*)\\Shared Usage")),
            speed: add(w!("\\Processor Information(_Total)\\% Processor Performance")),
            buffer: Vec::new(),
        };
        counters.collect();
        Some(counters)
    }

    fn collect(&self) -> bool {
        // SAFETY: the query is open.
        unsafe { PdhCollectQueryData(self.query) == 0 }
    }

    /// Every instance of a counter with its value.
    fn read(&mut self, counter: Option<PDH_HCOUNTER>, mut visit: impl FnMut(&str, f64)) {
        let Some(counter) = counter else { return };
        let (mut size, mut count) = (0, 0);
        // SAFETY: the first call only asks for the size. The second one gets a buffer of that
        // size with the alignment of the items. Names point into the same buffer.
        let items = unsafe {
            PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, None);
            if size == 0 {
                return;
            }
            self.buffer.resize((size as usize).div_ceil(8) + 64, 0);
            size = (self.buffer.len() * 8) as u32;
            let items = self.buffer.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            let result = PdhGetFormattedCounterArrayW(
                counter,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                Some(items),
            );
            if result != 0 {
                return;
            }
            std::slice::from_raw_parts(items, count as usize)
        };
        for item in items {
            if !matches!(item.FmtValue.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA) {
                continue;
            }
            // SAFETY: a NUL-terminated string inside the buffer, and the format asked for.
            let (name, value) = unsafe {
                (
                    String::from_utf16_lossy(item.szName.as_wide()),
                    item.FmtValue.Anonymous.doubleValue,
                )
            };
            visit(&name, value);
        }
    }
}

impl Drop for Counters {
    fn drop(&mut self) {
        // SAFETY: opened by us, closed once.
        unsafe { PdhCloseQuery(self.query) };
    }
}

impl Gpus {
    pub fn open() -> Self {
        Self {
            counters: Counters::open(),
            adapters: adapters(),
            loads: Vec::new(),
            processor_speed: 0.0,
        }
    }

    /// Fills `loads` and `processor_speed`, and tells about each process.
    pub fn read(&mut self) -> HashMap<u32, GpuUse> {
        let mut processes: HashMap<u32, GpuUse> = HashMap::new();
        let Some(counters) = &mut self.counters else { return processes };
        if !counters.collect() {
            return processes;
        }
        let place = |id: u64| self.adapters.iter().position(|(_, known)| *known == id);
        let mut loads: Vec<GpuLoad> =
            self.adapters.iter().map(|&(_, id)| GpuLoad { id, ..GpuLoad::default() }).collect();
        // By adapter and number, since a card may have several engines of one kind.
        let mut engines: HashMap<(usize, u32), (String, f32)> = HashMap::new();
        let mut most: HashMap<u32, f32> = HashMap::new();
        counters.read(counters.engines, |name, value| {
            let Some(engine) = parse_engine(name) else { return };
            let Some(adapter) = place(engine.adapter) else { return };
            let value = value as f32;
            let sum = engines
                .entry((adapter, engine.number))
                .or_insert_with(|| (engine_title(engine.kind), 0.0));
            sum.1 += value;
            if value > 0.0 {
                let process = processes.entry(engine.pid).or_default();
                process.percent += value;
                let highest = most.entry(engine.pid).or_default();
                if value > *highest {
                    *highest = value;
                    process.engine = format!("GPU {adapter} - {}", sum.0);
                }
            }
        });
        for ((adapter, _), (name, load)) in engines {
            let list = &mut loads[adapter].engines;
            let load = load.min(100.0);
            match list.iter_mut().find(|(known, _)| *known == name) {
                Some((_, known)) => *known = known.max(load),
                None => list.push((name, load)),
            }
        }
        counters.read(counters.process_memory, |name, value| {
            if let Some(pid) = instance_pid(name) {
                processes.entry(pid).or_default().memory += value as u64;
            }
        });
        counters.read(counters.dedicated, |name, value| {
            if let Some(adapter) = instance_luid(name).and_then(place) {
                loads[adapter].dedicated += value as u64;
            }
        });
        counters.read(counters.shared, |name, value| {
            if let Some(adapter) = instance_luid(name).and_then(place) {
                loads[adapter].shared += value as u64;
            }
        });
        let mut speed = 0.0;
        counters.read(counters.speed, |_, value| speed = value as f32);
        self.processor_speed = speed;
        for (load, (handle, _)) in loads.iter_mut().zip(&self.adapters) {
            load.engines.sort_by_key(|(name, _)| (engine_rank(name), name.clone()));
            let data = D3DKMT_ADAPTER_PERFDATA::default();
            let data = ask_adapter_with(*handle, KMTQAITYPE_ADAPTERPERFDATA, data);
            let tenths = data.map_or(0, |data| data.Temperature);
            load.temperature = (tenths > 0).then_some(tenths as f32 / 10.0);
        }
        self.loads = loads;
        processes
    }
}

/// The order of the charts.
fn engine_rank(name: &str) -> usize {
    ["3D", "Copy", "Video Encode", "Video Decode", "Video Codec"]
        .iter()
        .position(|known| *known == name)
        .unwrap_or(usize::MAX)
}

#[derive(Debug, PartialEq)]
struct Engine<'a> {
    pid: u32,
    adapter: u64,
    number: u32,
    kind: &'a str,
}

/// `pid_1234_luid_0x00000000_0x0000D620_phys_0_eng_3_engtype_3D`
fn parse_engine(name: &str) -> Option<Engine<'_>> {
    let (_, rest) = name.split_once("_eng_")?;
    let (number, kind) = rest.split_once("_engtype_")?;
    Some(Engine {
        pid: instance_pid(name)?,
        adapter: instance_luid(name)?,
        number: number.parse().ok()?,
        kind,
    })
}

fn instance_pid(name: &str) -> Option<u32> {
    name.strip_prefix("pid_")?.split('_').next()?.parse().ok()
}

fn instance_luid(name: &str) -> Option<u64> {
    let mut parts = name.split_once("luid_0x")?.1.split('_');
    let high = u64::from_str_radix(parts.next()?, 16).ok()?;
    let low = u64::from_str_radix(parts.next()?.strip_prefix("0x")?, 16).ok()?;
    Some(high << 32 | low)
}

/// "VideoDecode" is "Video Decode". An engine without a name is "Other".
fn engine_title(kind: &str) -> String {
    let mut title = String::new();
    let mut before = ' ';
    for letter in kind.replace('_', " ").chars() {
        if letter.is_uppercase() && before.is_lowercase() {
            title.push(' ');
        }
        title.push(letter);
        before = letter;
    }
    if title.is_empty() { "Other".into() } else { title }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_names() {
        let name = "pid_4312_luid_0x00000001_0x0000D620_phys_0_eng_7_engtype_VideoDecode";
        let engine = parse_engine(name).unwrap();
        assert_eq!((engine.pid, engine.adapter, engine.number), (4312, 0x1_0000_d620, 7));
        assert_eq!(engine_title(engine.kind), "Video Decode");
        assert_eq!(["3D", "Compute_0", ""].map(engine_title), ["3D", "Compute 0", "Other"]);
        assert_eq!(parse_engine("total"), None);
    }

    #[test]
    fn disk_rates() {
        let old = DISK_PERFORMANCE::default();
        let now = DISK_PERFORMANCE {
            BytesRead: 4_000_000,
            QueryTime: 20_000_000,
            IdleTime: 15_000_000,
            ReadTime: 6_000_000,
            ReadCount: 200,
            ..old
        };
        let load = disk_load(2, &now, &old, 2.0);
        assert_eq!((load.number, load.read, load.written), (2, 2_000_000, 0));
        assert_eq!((load.active, load.response), (25.0, 3.0));
        let quiet = DISK_PERFORMANCE { QueryTime: 20_000_000, IdleTime: 13_000_000, ..old };
        assert_eq!(disk_load(0, &quiet, &old, 2.0).active, 0.0, "nothing was asked of it");
    }

    #[test]
    fn network_share_is_of_the_larger_direction() {
        let load = NetworkLoad { received: 1_250_000, sent: 5, speed: 100_000_000, id: 0 };
        assert!((load.share() - 10.0).abs() < 0.01);
    }
}
