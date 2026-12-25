//! The sounds that explorer.exe makes: devices, the battery, and the volume. Which file belongs to
//! which event, or none, is up to the sound scheme of the user. Beeps of programs come from
//! Windows itself.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Devices::DeviceAndDriverInstallation::{
            CM_DEVNODE_STATUS_FLAGS, CM_GETIDLIST_FILTER_ENUMERATOR, CM_GETIDLIST_FILTER_PRESENT,
            CM_Get_DevNode_Status, CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW,
            CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW, CM_PROB, CR_SUCCESS, DN_HAS_PROBLEM,
        },
        Foundation::{HANDLE, HWND, LPARAM},
        Media::Audio::{
            PlaySoundW, SND_ALIAS, SND_ASYNC, SND_FLAGS, SND_LOOP, SND_NODEFAULT, SND_SYSTEM,
        },
        UI::WindowsAndMessaging::{
            DBT_DEVICEARRIVAL, DBT_DEVICEREMOVECOMPLETE, DBT_DEVTYP_DEVICEINTERFACE,
            DEV_BROADCAST_DEVICEINTERFACE_W, DEVICE_NOTIFY_WINDOW_HANDLE, HDEVNOTIFY,
            RegisterDeviceNotificationW, UnregisterDeviceNotification,
        },
    },
    core::{GUID, HSTRING, PCWSTR, w},
};

pub const CONNECT: &str = "DeviceConnect";
pub const DISCONNECT: &str = "DeviceDisconnect";
pub const FAIL: &str = "DeviceFail";
pub const BATTERY_LOW: &str = "LowBatteryAlarm";
pub const BATTERY_CRITICAL: &str = "CriticalBatteryAlarm";
/// After the volume was changed, so that one hears how loud it is now.
pub const VOLUME: &str = ".Default";

const DEVICES: [GUID; 3] = [
    // GUID_DEVINTERFACE_USB_DEVICE
    GUID::from_u128(0xa5dcbf10_6530_11d2_901f_00c04fb951ed),
    // GUID_DEVINTERFACE_MONITOR
    GUID::from_u128(0xe6f07b5f_ee97_4a90_b076_33f57bf4eaa7),
    // GUID_BTHPORT_DEVICE_INTERFACE
    GUID::from_u128(0x0850302a_b344_4fda_9be9_90576b8d46f0),
];
/// A device often consists of several, which arrive one after the other.
const TOGETHER: Duration = Duration::from_millis(1200);

/// By the name of the event. Returns at once. The next sound cuts this one off.
pub fn play(event: &str) {
    play_with(event, SND_FLAGS(0));
}

/// Until [`stop`].
pub fn repeat(event: &str) {
    play_with(event, SND_LOOP);
}

fn play_with(event: &str, more: SND_FLAGS) {
    let flags = SND_ALIAS | SND_ASYNC | SND_NODEFAULT | SND_SYSTEM | more;
    // SAFETY: Windows looks the name up before it returns.
    if !unsafe { PlaySoundW(&HSTRING::from(event), None, flags) }.as_bool() {
        tracing::debug!(event, "no sound");
    }
}

pub fn stop() {
    // SAFETY: no name means that the current sound ends.
    let _ = unsafe { PlaySoundW(PCWSTR::null(), None, SND_FLAGS(0)) };
}

/// Tells about devices that come and go.
pub struct Devices {
    registered: Vec<HDEVNOTIFY>,
    last: Cell<Option<(bool, Instant)>>,
    /// Those with a problem, by their ids.
    broken: RefCell<BTreeSet<String>>,
}

impl Devices {
    /// `WM_DEVICECHANGE` arrives at `hwnd`.
    pub fn listen(hwnd: HWND) -> Self {
        let register = |class: &GUID| {
            let filter = DEV_BROADCAST_DEVICEINTERFACE_W {
                dbcc_size: size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32,
                dbcc_devicetype: DBT_DEVTYP_DEVICEINTERFACE.0,
                dbcc_classguid: *class,
                ..Default::default()
            };
            // SAFETY: the filter knows its size and is copied. The window is ours.
            unsafe {
                RegisterDeviceNotificationW(
                    HANDLE(hwnd.0),
                    (&raw const filter).cast(),
                    DEVICE_NOTIFY_WINDOW_HANDLE,
                )
            }
            .inspect_err(|error| tracing::warn!(%error, "no sounds for some devices"))
            .ok()
        };
        Self {
            registered: DEVICES.iter().filter_map(register).collect(),
            last: Cell::new(None),
            broken: RefCell::new(broken()),
        }
    }

    /// Makes the sound that belongs to a `WM_DEVICECHANGE`.
    pub fn hear(&self, event: usize, l: LPARAM) {
        let came = match event as u32 {
            DBT_DEVICEARRIVAL => true,
            DBT_DEVICEREMOVECOMPLETE => false,
            _ => return,
        };
        if l.0 == 0 {
            return;
        }
        // SAFETY: for these events Windows passes a structure that begins with its size and kind.
        let kind = unsafe { *(l.0 as *const u32).add(1) };
        if kind != DBT_DEVTYP_DEVICEINTERFACE.0 || !self.is_new(came, Instant::now()) {
            return;
        }
        play(if came { CONNECT } else { DISCONNECT });
    }

    fn is_new(&self, came: bool, now: Instant) -> bool {
        let last = self.last.replace(Some((came, now)));
        last.is_none_or(|(before, at)| before != came || now.duration_since(at) > TOGETHER)
    }

    /// For the list from [`broken`]: a device that cannot be used never arrives.
    pub fn compare(&self, now: BTreeSet<String>) {
        let before = self.broken.replace(now);
        if self.broken.borrow().difference(&before).next().is_some() {
            play(FAIL);
        }
    }
}

impl Drop for Devices {
    fn drop(&mut self) {
        for registered in self.registered.drain(..) {
            // SAFETY: registered above and ended once.
            let _ = unsafe { UnregisterDeviceNotification(registered) };
        }
    }
}

/// All USB devices with a problem. Takes a few milliseconds.
pub fn broken() -> BTreeSet<String> {
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    let mut found = BTreeSet::new();
    // SAFETY: static strings, valid out-pointers, and a buffer whose length is known to Windows.
    unsafe {
        let mut length = 0;
        if CM_Get_Device_ID_List_SizeW(&mut length, w!("USB"), flags) != CR_SUCCESS {
            return found;
        }
        // Another one may come in between.
        let mut buffer = vec![0u16; length as usize + 512];
        if CM_Get_Device_ID_ListW(w!("USB"), &mut buffer, flags) != CR_SUCCESS {
            return found;
        }
        for id in buffer.split(|unit| *unit == 0).filter(|id| !id.is_empty()) {
            let id = String::from_utf16_lossy(id);
            let (mut node, mut status, mut problem) =
                (0, CM_DEVNODE_STATUS_FLAGS::default(), CM_PROB::default());
            let name = HSTRING::from(&id);
            if CM_Locate_DevNodeW(&mut node, &name, CM_LOCATE_DEVNODE_NORMAL) == CR_SUCCESS
                && CM_Get_DevNode_Status(&mut status, &mut problem, node, 0) == CR_SUCCESS
                && status.contains(DN_HAS_PROBLEM)
            {
                found.insert(id);
            }
        }
    }
    found
}

/// The alarm that is due when the battery goes from one level to another, both in percent.
pub fn battery_alarm(before: u8, now: u8, charging: bool) -> Option<&'static str> {
    let crosses = |limit: u8| !charging && before > limit && now <= limit;
    if crosses(5) {
        Some(BATTERY_CRITICAL)
    } else if crosses(10) {
        Some(BATTERY_LOW)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_sound_for_one_device() {
        let devices =
            Devices { registered: Vec::new(), last: Cell::new(None), broken: RefCell::default() };
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        assert!(devices.is_new(true, start));
        assert!(!devices.is_new(true, after(300)));
        assert!(!devices.is_new(true, after(1400)), "still the same device");
        assert!(devices.is_new(false, after(1500)), "pulled out again");
        assert!(devices.is_new(false, after(4000)));
    }

    #[test]
    fn alarms_of_the_battery() {
        assert_eq!(battery_alarm(11, 10, false), Some(BATTERY_LOW));
        assert_eq!(battery_alarm(6, 4, false), Some(BATTERY_CRITICAL));
        assert_eq!(battery_alarm(12, 3, false), Some(BATTERY_CRITICAL));
        assert_eq!(battery_alarm(10, 9, false), None);
        assert_eq!(battery_alarm(11, 10, true), None);
    }

    #[test]
    fn devices_can_be_listed() {
        // Whatever is plugged in here, it has a name.
        assert!(broken().iter().all(|id| id.to_uppercase().starts_with(r"USB\")));
    }
}
