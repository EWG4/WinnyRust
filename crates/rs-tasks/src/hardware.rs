//! What is built into the computer. Asked once, except for the network, which changes.

use std::collections::HashMap;

use windows::{
    Wdk::Graphics::Direct3D::{
        D3DKMT_ADAPTERADDRESS, D3DKMT_ADAPTERREGISTRYINFO, D3DKMT_SEGMENTSIZEINFO,
        KMTQAITYPE_ADAPTERADDRESS, KMTQAITYPE_ADAPTERREGISTRYINFO, KMTQAITYPE_DRIVERVERSION,
        KMTQAITYPE_GETSEGMENTSIZE,
    },
    Win32::{
        Foundation::{HANDLE, WIN32_ERROR},
        NetworkManagement::{
            IpHelper::{
                GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
                GetAdaptersAddresses, IF_TYPE_IEEE80211, IP_ADAPTER_ADDRESSES_LH,
            },
            WiFi::{
                WLAN_CONNECTION_ATTRIBUTES, WlanCloseHandle, WlanFreeMemory, WlanOpenHandle,
                WlanQueryInterface, wlan_intf_opcode_current_connection,
            },
        },
        Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6},
        Storage::FileSystem::{BusTypeNvme, BusTypeUsb, GetDiskFreeSpaceExW, GetLogicalDrives},
        System::{
            Ioctl::{
                DEVICE_SEEK_PENALTY_DESCRIPTOR, DISK_GEOMETRY_EX, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
                IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_QUERY_PROPERTY,
                STORAGE_DEVICE_DESCRIPTOR, STORAGE_DEVICE_NUMBER, STORAGE_PROPERTY_ID,
                StorageDeviceProperty, StorageDeviceSeekPenaltyProperty,
            },
            Power::{CallNtPowerInformation, PROCESSOR_POWER_INFORMATION, ProcessorInformation},
            SystemInformation::{
                GetLogicalProcessorInformationEx, GetPhysicallyInstalledSystemMemory,
                GetSystemFirmwareTable, RSMB, RelationAll, RelationCache, RelationProcessorCore,
                RelationProcessorPackage, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
            },
            Threading::{IsProcessorFeaturePresent, PF_VIRT_FIRMWARE_ENABLED},
        },
    },
    core::{GUID, HSTRING, PWSTR},
};

use crate::{
    devices::{Device, adapters, ask_adapter},
    registry,
};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Hardware {
    pub processor: Processor,
    pub memory: MemoryModules,
    pub disks: Vec<DiskFacts>,
    pub networks: Vec<NetworkFacts>,
    pub gpus: Vec<GpuFacts>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Processor {
    pub name: String,
    /// The speed it is sold with.
    pub megahertz: u32,
    pub sockets: usize,
    pub cores: usize,
    pub logical: usize,
    pub virtualization: bool,
    /// This is a virtual machine.
    pub is_guest: bool,
    /// Bytes at level 1, 2 and 3.
    pub caches: [u64; 3],
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MemoryModules {
    pub installed: u64,
    /// Such as "DDR4".
    pub kind: &'static str,
    /// Megatransfers per second.
    pub speed: u32,
    pub used_slots: usize,
    pub slots: usize,
    pub form: &'static str,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DiskFacts {
    pub number: u32,
    pub name: String,
    /// Such as "C: D:".
    pub letters: String,
    pub kind: &'static str,
    pub capacity: u64,
    pub formatted: u64,
    pub is_system: bool,
    pub page_file: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct NetworkFacts {
    pub id: u64,
    /// Such as "Ethernet".
    pub name: String,
    /// The hardware.
    pub adapter: String,
    pub wireless: bool,
    pub dns: String,
    pub ipv4: String,
    pub ipv6: String,
    pub ssid: String,
    /// Percent.
    pub signal: Option<u32>,
    pub wifi: &'static str,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GpuFacts {
    pub id: u64,
    pub name: String,
    pub driver: String,
    pub date: String,
    /// Such as "3.2".
    pub model: String,
    pub location: String,
    pub dedicated: u64,
    pub shared: u64,
}

pub fn look() -> Hardware {
    Hardware {
        processor: processor(),
        memory: memory(),
        disks: disks(),
        networks: networks(),
        gpus: gpus(),
    }
}

#[allow(non_upper_case_globals, reason = "the names Windows gives them")]
fn processor() -> Processor {
    let key = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";
    let mut result = Processor {
        name: registry::machine_text(key, "ProcessorNameString").unwrap_or_default().trim().into(),
        megahertz: registry::machine_number(key, "~MHz").unwrap_or(0),
        // SAFETY: only a number is passed.
        virtualization: unsafe { IsProcessorFeaturePresent(PF_VIRT_FIRMWARE_ENABLED) }.as_bool()
            // Below a hypervisor of its own, Windows does not see the switch, but uses it.
            || hypervisor() == Some(Hypervisor::Own),
        is_guest: hypervisor() == Some(Hypervisor::Foreign),
        ..Processor::default()
    };
    // More exact than the registry, where Windows notes what it measured at the start.
    let mut speeds = vec![PROCESSOR_POWER_INFORMATION::default(); 1024];
    let size = size_of_val(speeds.as_slice()) as u32;
    let out = Some(speeds.as_mut_ptr().cast());
    // SAFETY: pointer and size describe the array.
    if unsafe { CallNtPowerInformation(ProcessorInformation, None, 0, out, size) }.is_ok() {
        result.megahertz = speeds[0].MaxMhz;
    }
    let mut length = 0;
    // SAFETY: the first call only asks for the size.
    let _ = unsafe { GetLogicalProcessorInformationEx(RelationAll, None, &mut length) };
    let mut buffer = vec![0u64; (length as usize).div_ceil(8)];
    let start = buffer.as_mut_ptr().cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>();
    // SAFETY: the buffer has the size Windows asked for.
    if unsafe { GetLogicalProcessorInformationEx(RelationAll, Some(start), &mut length) }.is_err() {
        return result;
    }
    let mut at = 0;
    while at + 8 <= length as usize {
        // SAFETY: Windows built a list inside the buffer; each entry has its size at the start,
        // and its kind decides which part of the union is valid. Entries can be shorter than the
        // whole union, so only the fields needed are read.
        unsafe {
            let entry = start.byte_add(at);
            match (*entry).Relationship {
                RelationProcessorCore => {
                    result.cores += 1;
                    let processor = &raw const (*entry).Anonymous.Processor;
                    let mask = (*processor).GroupMask[0].Mask;
                    result.logical += mask.count_ones() as usize;
                }
                RelationProcessorPackage => result.sockets += 1,
                RelationCache => {
                    let cache = &raw const (*entry).Anonymous.Cache;
                    if let Some(sum) =
                        result.caches.get_mut(((*cache).Level as usize).wrapping_sub(1))
                    {
                        *sum += u64::from((*cache).CacheSize);
                    }
                }
                _ => {}
            }
            let size = (*entry).Size as usize;
            if size == 0 {
                break;
            }
            at += size;
        }
    }
    result
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Hypervisor {
    /// Started by this Windows, for Hyper-V or its own protection.
    Own,
    Foreign,
}

#[cfg(target_arch = "x86_64")]
fn hypervisor() -> Option<Hypervisor> {
    use std::arch::x86_64::__cpuid;
    const PRESENT: u32 = 1 << 31;
    const MAY_CREATE_PARTITIONS: u32 = 1;
    if __cpuid(1).ecx & PRESENT == 0 {
        return None;
    }
    let vendor = __cpuid(0x4000_0000);
    let is_microsoft =
        [vendor.ebx, vendor.ecx, vendor.edx].map(u32::to_le_bytes).concat() == b"Microsoft Hv";
    let is_own = is_microsoft
        && vendor.eax >= 0x4000_0003
        && __cpuid(0x4000_0003).ebx & MAY_CREATE_PARTITIONS != 0;
    Some(if is_own { Hypervisor::Own } else { Hypervisor::Foreign })
}

#[cfg(not(target_arch = "x86_64"))]
fn hypervisor() -> Option<Hypervisor> {
    None
}

fn memory() -> MemoryModules {
    // SAFETY: the first call only asks for the size; the second gets a buffer of it.
    let table = unsafe {
        let size = GetSystemFirmwareTable(RSMB, 0, None);
        let mut table = vec![0u8; size as usize];
        let size = GetSystemFirmwareTable(RSMB, 0, Some(&mut table));
        table.truncate(size as usize);
        table
    };
    let mut kilobytes = 0;
    // SAFETY: a valid out-pointer.
    let _ = unsafe { GetPhysicallyInstalledSystemMemory(&mut kilobytes) };
    // Eight bytes from Windows come before the table itself.
    let modules = parse_modules(table.get(8..).unwrap_or_default());
    MemoryModules { installed: kilobytes * 1024, ..modules }
}

/// Structure 17 of the SMBIOS table describes one slot.
fn parse_modules(mut table: &[u8]) -> MemoryModules {
    let mut result = MemoryModules::default();
    while let [kind, length, ..] = *table {
        let length = length as usize;
        if length < 4 || table.len() < length {
            break;
        }
        let word = |at: usize| match table[..length].get(at..at + 2) {
            Some(bytes) => u16::from_le_bytes([bytes[0], bytes[1]]),
            None => 0,
        };
        if kind == 17 {
            result.slots += 1;
            if word(0x0c) != 0 {
                result.used_slots += 1;
                let speed = if word(0x20) != 0 { word(0x20) } else { word(0x15) };
                result.speed = result.speed.max(speed.into());
                result.form = match table.get(0x0e) {
                    Some(0x09) => "DIMM",
                    Some(0x0d) => "SODIMM",
                    Some(0x0b) => "Row of chips",
                    Some(0x05) => "Chip",
                    _ => "Other",
                };
                result.kind = match table.get(0x12) {
                    Some(0x18) => "DDR3",
                    Some(0x1a) => "DDR4",
                    Some(0x1b..=0x1d) => "LPDDR",
                    Some(0x1e) => "LPDDR4",
                    Some(0x22) => "DDR5",
                    Some(0x23) => "LPDDR5",
                    _ => "",
                };
            }
        }
        // Texts follow, and two zeros end them.
        let texts = &table[length..];
        let Some(end) = texts.windows(2).position(|pair| pair == [0, 0]) else { break };
        table = &texts[end + 2..];
    }
    result
}

/// The answer to `StorageDeviceProperty`: a header, and texts at the offsets it names.
#[repr(C, align(8))]
struct DeviceText {
    bytes: [u8; 1024],
}

impl Default for DeviceText {
    fn default() -> Self {
        Self { bytes: [0; 1024] }
    }
}

#[derive(Default)]
#[repr(C)]
struct Geometry {
    geometry: DISK_GEOMETRY_EX,
    /// Partition details follow, which nobody here needs.
    rest: [u64; 32],
}

fn property(id: STORAGE_PROPERTY_ID) -> [u8; 12] {
    let mut question = [0; 12];
    question[..4].copy_from_slice(&id.0.to_le_bytes());
    question
}

#[allow(non_upper_case_globals, reason = "the names Windows gives them")]
fn disks() -> Vec<DiskFacts> {
    let mut disks = Vec::new();
    for number in 0..32 {
        let Some(device) = Device::open(&format!(r"\\.\PhysicalDrive{number}")) else { continue };
        // SAFETY: these questions fill in the structures given, which are only numbers.
        let (text, geometry, seek) = unsafe {
            (
                device.ask::<DeviceText>(
                    IOCTL_STORAGE_QUERY_PROPERTY,
                    &property(StorageDeviceProperty),
                ),
                device.ask::<Geometry>(IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[]),
                device.ask::<DEVICE_SEEK_PENALTY_DESCRIPTOR>(
                    IOCTL_STORAGE_QUERY_PROPERTY,
                    &property(StorageDeviceSeekPenaltyProperty),
                ),
            )
        };
        let mut facts = DiskFacts { number, ..DiskFacts::default() };
        facts.capacity = geometry.map_or(0, |all| all.geometry.DiskSize.max(0) as u64);
        // Some USB boxes do not say what is inside.
        let turns = seek.map(|seek| seek.IncursSeekPenalty != 0);
        facts.kind = match turns {
            Some(true) => "HDD",
            Some(false) => "SSD",
            None => "Unknown",
        };
        if let Some(text) = text {
            // SAFETY: the buffer is larger than the header and aligned for it.
            let header = unsafe { &*text.bytes.as_ptr().cast::<STORAGE_DEVICE_DESCRIPTOR>() };
            facts.name = [header.VendorIdOffset, header.ProductIdOffset]
                .into_iter()
                .filter(|&offset| offset != 0)
                .filter_map(|offset| text.bytes.get(offset as usize..))
                .map(|rest| rest.iter().take_while(|byte| **byte != 0).map(|&byte| byte as char))
                .map(|letters| letters.collect::<String>().trim().to_owned())
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            facts.kind = match header.BusType {
                BusTypeNvme => "SSD (NVMe)",
                BusTypeUsb if header.RemovableMedia != 0 => "Removable",
                BusTypeUsb if turns == Some(true) => "HDD (USB)",
                BusTypeUsb if turns.is_none() => "USB",
                BusTypeUsb => "SSD (USB)",
                _ => facts.kind,
            };
        }
        disks.push(facts);
    }
    add_volumes(&mut disks);
    disks
}

fn add_volumes(disks: &mut [DiskFacts]) {
    let system = std::env::var("SystemDrive").unwrap_or_default().to_uppercase();
    let paging = registry::machine_text(
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management",
        "ExistingPageFiles",
    )
    .unwrap_or_default()
    .to_uppercase();
    // SAFETY: no pointers are passed.
    let present = unsafe { GetLogicalDrives() };
    for letter in (0..26u8).filter(|index| present & 1 << index != 0).map(|index| b'A' + index) {
        let drive = format!("{}:", letter as char);
        let Some(volume) = Device::open(&format!(r"\\.\{drive}")) else { continue };
        // SAFETY: this question fills in a STORAGE_DEVICE_NUMBER, which is only numbers.
        let number: Option<STORAGE_DEVICE_NUMBER> =
            unsafe { volume.ask(IOCTL_STORAGE_GET_DEVICE_NUMBER, &[]) };
        // Drives with a disc have numbers of their own.
        const DISK: u32 = 7;
        let Some(number) = number.filter(|number| number.DeviceType == DISK) else { continue };
        let Some(disk) = disks.iter_mut().find(|disk| disk.number == number.DeviceNumber) else {
            continue;
        };
        let mut size = 0;
        let root = HSTRING::from(format!(r"{drive}\"));
        // SAFETY: a valid string and out-pointer.
        let _ = unsafe { GetDiskFreeSpaceExW(&root, None, Some(&mut size), None) };
        disk.formatted += size;
        disk.is_system |= drive == system;
        disk.page_file |= paging.contains(&format!(r"\{drive}\"));
        if !disk.letters.is_empty() {
            disk.letters.push(' ');
        }
        disk.letters.push_str(&drive);
    }
}

fn text(pointer: PWSTR) -> String {
    if pointer.is_null() {
        return String::new();
    }
    // SAFETY: Windows gave a NUL-terminated string that is still allocated.
    String::from_utf16_lossy(unsafe { pointer.as_wide() })
}

pub fn networks() -> Vec<NetworkFacts> {
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size = 32 * 1024;
    let mut buffer: Vec<u64> = Vec::new();
    for _ in 0..3 {
        buffer.resize((size as usize).div_ceil(8), 0);
        let first = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: the buffer has the size given, and the alignment of the structure.
        let result = unsafe {
            GetAdaptersAddresses(AF_UNSPEC.0.into(), flags, None, Some(first), &mut size)
        };
        if result == 0 {
            // SAFETY: Windows built a list inside the buffer, which stays alive meanwhile.
            return unsafe { read_adapters(first) };
        }
    }
    Vec::new()
}

/// # Safety
/// `next` must be null or start a list made by `GetAdaptersAddresses`.
unsafe fn read_adapters(mut next: *const IP_ADAPTER_ADDRESSES_LH) -> Vec<NetworkFacts> {
    let mut found = Vec::new();
    // SAFETY: promised by the caller: pointers are null, or lead to parts of the same buffer. The
    // family says which kind of address it is.
    unsafe {
        while let Some(adapter) = next.as_ref() {
            next = adapter.Next;
            let mut facts = NetworkFacts {
                id: adapter.Luid.Value,
                name: text(adapter.FriendlyName),
                adapter: text(adapter.Description),
                dns: text(adapter.DnsSuffix),
                wireless: adapter.IfType == IF_TYPE_IEEE80211,
                ..NetworkFacts::default()
            };
            let mut address = adapter.FirstUnicastAddress;
            while let Some(entry) = address.as_ref() {
                address = entry.Next;
                let Some(socket) = entry.Address.lpSockaddr.as_ref() else { continue };
                match socket.sa_family {
                    AF_INET if facts.ipv4.is_empty() => {
                        let bytes =
                            (*entry.Address.lpSockaddr.cast::<SOCKADDR_IN>()).sin_addr.S_un.S_addr;
                        facts.ipv4 = std::net::Ipv4Addr::from(bytes.to_ne_bytes()).to_string();
                    }
                    AF_INET6 => {
                        let bytes =
                            (*entry.Address.lpSockaddr.cast::<SOCKADDR_IN6>()).sin6_addr.u.Byte;
                        // The one that starts with fe80 is listed last, as Windows shows it.
                        facts.ipv6 = std::net::Ipv6Addr::from(bytes).to_string();
                    }
                    _ => {}
                }
            }
            if facts.wireless
                && let Ok(id) = adapter.AdapterName.to_string()
                && let Ok(id) = GUID::try_from(id.trim_matches(['{', '}']))
            {
                add_wifi(&mut facts, &id);
            }
            found.push(facts);
        }
    }
    found
}

fn add_wifi(facts: &mut NetworkFacts, adapter: &GUID) {
    let (mut version, mut handle) = (0, HANDLE::default());
    let (mut size, mut data) = (0, std::ptr::null_mut());
    // SAFETY: valid out-pointers. The answer is copied before it is freed, and the handle closed.
    unsafe {
        if WIN32_ERROR(WlanOpenHandle(2, None, &mut version, &mut handle)).is_err() {
            return;
        }
        let kind = wlan_intf_opcode_current_connection;
        let result = WlanQueryInterface(handle, adapter, kind, None, &mut size, &mut data, None);
        if WIN32_ERROR(result).is_ok() && !data.is_null() {
            let association =
                (*data.cast::<WLAN_CONNECTION_ATTRIBUTES>()).wlanAssociationAttributes;
            let length = (association.dot11Ssid.uSSIDLength as usize).min(32);
            facts.ssid =
                String::from_utf8_lossy(&association.dot11Ssid.ucSSID[..length]).into_owned();
            facts.signal = Some(association.wlanSignalQuality);
            facts.wifi = match association.dot11PhyType.0 {
                4 | 6 => "802.11g",
                5 => "802.11b",
                7 => "802.11n",
                8 => "802.11ac",
                10 => "802.11ax",
                11 => "802.11be",
                _ => "802.11",
            };
            WlanFreeMemory(data);
        }
        WlanCloseHandle(handle, None);
    }
}

fn gpus() -> Vec<GpuFacts> {
    // Drivers, by the name of their card.
    let mut drivers: HashMap<String, (String, String)> = HashMap::new();
    let class = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    for index in 0..32 {
        let key = format!(r"{class}\{index:04}");
        let read = |name: &str| registry::machine_text(&key, name);
        if let (Some(card), Some(version)) = (read("DriverDesc"), read("DriverVersion")) {
            drivers.insert(card, (version, read("DriverDate").unwrap_or_default()));
        }
    }
    adapters()
        .into_iter()
        .map(|(handle, id)| {
            let name =
                ask_adapter::<D3DKMT_ADAPTERREGISTRYINFO>(handle, KMTQAITYPE_ADAPTERREGISTRYINFO)
                    .map(|info| {
                        let units = &info.AdapterString;
                        let end = units.iter().position(|unit| *unit == 0).unwrap_or(units.len());
                        String::from_utf16_lossy(&units[..end])
                    })
                    .unwrap_or_default();
            let size: D3DKMT_SEGMENTSIZEINFO =
                ask_adapter(handle, KMTQAITYPE_GETSEGMENTSIZE).unwrap_or_default();
            let place: Option<D3DKMT_ADAPTERADDRESS> =
                ask_adapter(handle, KMTQAITYPE_ADAPTERADDRESS);
            let model: u32 = ask_adapter(handle, KMTQAITYPE_DRIVERVERSION).unwrap_or(0);
            let (driver, date) = drivers.get(&name).cloned().unwrap_or_default();
            GpuFacts {
                id,
                name,
                driver,
                date,
                model: format!("{}.{}", model / 1000, model % 1000 / 100),
                location: place.map_or_else(String::new, |place| {
                    format!(
                        "PCI bus {}, device {}, function {}",
                        place.BusNumber, place.DeviceNumber, place.FunctionNumber
                    )
                }),
                dedicated: size.DedicatedVideoMemorySize,
                shared: size.SharedSystemMemorySize,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_in_a_firmware_table() {
        let mut slot = vec![0u8; 0x22];
        (slot[0], slot[1]) = (17, 0x22);
        let empty = slot.clone();
        slot[0x0c..0x0e].copy_from_slice(&8192u16.to_le_bytes());
        (slot[0x0e], slot[0x12]) = (9, 0x1a);
        slot[0x20..0x22].copy_from_slice(&3000u16.to_le_bytes());
        let mut table = vec![1, 4, 0, 0, b'x', 0, 0];
        for part in [slot, empty] {
            table.extend(part);
            table.extend([0, 0]);
        }
        let modules = parse_modules(&table);
        assert_eq!((modules.used_slots, modules.slots, modules.speed), (1, 2, 3000));
        assert_eq!((modules.form, modules.kind), ("DIMM", "DDR4"));
        assert_eq!(parse_modules(&[17, 200, 0]), MemoryModules::default(), "cut off");
    }

    /// `cargo test -p rs-tasks -- --nocapture this_computer`
    #[test]
    fn this_computer() {
        let all = look();
        println!("{all:#?}");
        assert!(!all.processor.name.is_empty() && all.processor.cores > 0);
        assert!(all.processor.logical >= all.processor.cores && all.processor.sockets > 0);
        assert!(all.memory.installed > 0);
        assert!(all.disks.iter().any(|disk| disk.is_system && disk.capacity >= disk.formatted));
    }
}
