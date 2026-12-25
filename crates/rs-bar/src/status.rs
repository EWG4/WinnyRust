//! Network, battery and keyboard language. Windows reports changes; nothing is polled.

use std::ffi::c_void;

use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, LPARAM, WPARAM},
        Globalization::{GetLocaleInfoEx, LCIDToLocaleName, LOCALE_SISO639LANGNAME2},
        NetworkManagement::IpHelper::{
            CancelMibChangeNotify2, GetBestInterface, GetIfEntry2, GetNetworkConnectivityHint,
            IF_TYPE_IEEE80211, MIB_IF_ROW2, NotifyNetworkConnectivityHintChange,
        },
        Networking::WinSock::{
            NL_NETWORK_CONNECTIVITY_HINT, NetworkConnectivityLevelHintConstrainedInternetAccess,
            NetworkConnectivityLevelHintInternetAccess, NetworkConnectivityLevelHintLocalAccess,
        },
        System::{
            Power::{
                GetSystemPowerStatus, HPOWERNOTIFY, RegisterPowerSettingNotification,
                SYSTEM_POWER_STATUS, UnregisterPowerSettingNotification,
            },
            SystemServices::{GUID_ACDC_POWER_SOURCE, GUID_BATTERY_PERCENTAGE_REMAINING},
        },
        UI::{
            Input::KeyboardAndMouse::{GetKeyboardLayout, GetKeyboardLayoutList, HKL},
            WindowsAndMessaging::{
                DEVICE_NOTIFY_WINDOW_HANDLE, GUITHREADINFO, GetGUIThreadInfo,
                GetWindowThreadProcessId, PostMessageW, WM_INPUTLANGCHANGEREQUEST,
            },
        },
    },
    core::PCWSTR,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Network {
    #[default]
    Offline,
    /// Connected, but Windows found no internet access.
    NoInternet,
    Wifi,
    Wired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub network: Network,
    /// `None` on a desktop computer.
    pub battery: Option<Battery>,
    /// Such as "ENG". `None` with a single keyboard layout, as in Windows.
    pub language: Option<String>,
}

pub fn network() -> Network {
    let mut hint = NL_NETWORK_CONNECTIVITY_HINT::default();
    // SAFETY: `hint` is a valid out-pointer.
    if unsafe { GetNetworkConnectivityHint(&mut hint) }.is_err() {
        return Network::Offline;
    }
    let level = hint.ConnectivityLevel;
    if level == NetworkConnectivityLevelHintLocalAccess
        || level == NetworkConnectivityLevelHintConstrainedInternetAccess
    {
        return Network::NoInternet;
    }
    if level != NetworkConnectivityLevelHintInternetAccess {
        return Network::Offline;
    }
    let mut row = MIB_IF_ROW2::default();
    // Any public address will do: this only reads the routing table and sends nothing.
    let anywhere = u32::from_ne_bytes([1, 1, 1, 1]);
    // SAFETY: both out-pointers are valid. The row is looked up by the index set before.
    let found = unsafe {
        GetBestInterface(anywhere, &mut row.InterfaceIndex) == 0 && GetIfEntry2(&mut row).is_ok()
    };
    if found && row.Type == IF_TYPE_IEEE80211 { Network::Wifi } else { Network::Wired }
}

pub fn battery() -> Option<Battery> {
    let mut power = SYSTEM_POWER_STATUS::default();
    // SAFETY: `power` is a valid out-pointer.
    unsafe { GetSystemPowerStatus(&mut power) }.ok()?;
    parse_battery(&power)
}

fn parse_battery(power: &SYSTEM_POWER_STATUS) -> Option<Battery> {
    const NO_BATTERY: u8 = 128;
    const UNKNOWN: u8 = 255;
    let missing = power.BatteryFlag & NO_BATTERY != 0 || power.BatteryLifePercent == UNKNOWN;
    (!missing).then_some(Battery {
        percent: power.BatteryLifePercent.min(100),
        charging: power.ACLineStatus == 1,
    })
}

fn layouts() -> Vec<HKL> {
    // SAFETY: without a buffer the call returns the number of layouts, with one it fills it.
    unsafe {
        let count = GetKeyboardLayoutList(None).max(0) as usize;
        let mut list = vec![HKL::default(); count];
        let filled = GetKeyboardLayoutList(Some(&mut list)).max(0) as usize;
        list.truncate(filled);
        list
    }
}

/// The control that has the keyboard in the program `window` belongs to. Chromium and others
/// may run it on a different thread than the window itself, and the layout is per thread.
fn focused_control(window: HWND) -> HWND {
    let mut info =
        GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    // SAFETY: `info` has its size set; handles and ids are passed by value and may be stale.
    let result = unsafe { GetGUIThreadInfo(GetWindowThreadProcessId(window, None), &mut info) };
    if result.is_ok() && !info.hwndFocus.is_invalid() { info.hwndFocus } else { window }
}

fn layout_of(window: HWND) -> HKL {
    // SAFETY: handles and ids are passed by value.
    unsafe { GetKeyboardLayout(GetWindowThreadProcessId(focused_control(window), None)) }
}

/// The language typed in `window`, the last one the user worked in.
pub fn language(window: HWND) -> Option<String> {
    (layouts().len() > 1).then(|| language_name(layout_of(window))).flatten()
}

fn language_name(layout: HKL) -> Option<String> {
    // The low word is the language, the high word the physical layout.
    let language = layout.0 as usize as u32 & 0xffff;
    let mut locale = [0u16; 85];
    let mut name = [0u16; 16];
    // SAFETY: buffer lengths are passed with the buffers; `locale` is NUL-terminated on success.
    let length = unsafe {
        if LCIDToLocaleName(language, Some(&mut locale), 0) == 0 {
            return None;
        }
        GetLocaleInfoEx(PCWSTR(locale.as_ptr()), LOCALE_SISO639LANGNAME2, Some(&mut name))
    };
    // `length` counts the terminating NUL.
    (length > 1).then(|| String::from_utf16_lossy(&name[..length as usize - 1]).to_uppercase())
}

/// Asks `window` to switch to the next layout, without touching the focus.
pub fn next_language(window: HWND) {
    let list = layouts();
    let current = layout_of(window);
    // A layout that is not in the list belongs to a program with its own; start over.
    let index = list.iter().position(|layout| *layout == current).map_or(0, |index| index + 1);
    let Some(next) = list.get(index % list.len().max(1)) else { return };
    let control = focused_control(window);
    tracing::debug!(?window, ?control, ?current, ?next, "switching the keyboard layout");
    // Some programs handle the request only in the control, others only in the window. The
    // second request changes nothing if the first one worked.
    for target in [control, window] {
        // SAFETY: posting takes no pointers; the layout is passed by value.
        let result = unsafe {
            let layout = LPARAM(next.0 as isize);
            PostMessageW(Some(target), WM_INPUTLANGCHANGEREQUEST, WPARAM(0), layout)
        };
        if let Err(error) = result {
            // "Access denied": the program runs as administrator.
            tracing::warn!(%error, "could not switch the keyboard layout");
        }
    }
}

/// Posts a message to a window when the network or the battery changes.
pub struct Watch {
    network: HANDLE,
    power: Vec<HPOWERNOTIFY>,
    target: *mut Target,
}

struct Target {
    window: isize,
    message: u32,
}

impl Watch {
    /// Battery changes arrive at `window` as `WM_POWERBROADCAST`, network changes as `message`.
    pub fn start(window: HWND, message: u32) -> Self {
        let target = Box::into_raw(Box::new(Target { window: window.0 as isize, message }));
        let mut network = HANDLE::default();
        // SAFETY: `target` stays allocated until `Drop` has cancelled the notification.
        let result = unsafe {
            NotifyNetworkConnectivityHintChange(
                Some(network_changed),
                Some(target.cast()),
                0,
                &mut network,
            )
        };
        if result.is_err() {
            tracing::warn!(?result, "cannot watch the network");
        }
        let power = [GUID_BATTERY_PERCENTAGE_REMAINING, GUID_ACDC_POWER_SOURCE]
            .iter()
            .filter_map(|setting| {
                // SAFETY: the window is alive and the GUID outlives the call.
                unsafe {
                    RegisterPowerSettingNotification(
                        HANDLE(window.0),
                        setting,
                        DEVICE_NOTIFY_WINDOW_HANDLE,
                    )
                }
                .inspect_err(|error| tracing::warn!(%error, "cannot watch the battery"))
                .ok()
            })
            .collect();
        Self { network, power, target }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: each registration is ours and undone once. CancelMibChangeNotify2 waits for a
        // running callback, which never blocks, so afterwards nothing refers to `target`.
        unsafe {
            for registration in self.power.drain(..) {
                let _ = UnregisterPowerSettingNotification(registration);
            }
            if !self.network.is_invalid() {
                let _ = CancelMibChangeNotify2(self.network);
            }
            drop(Box::from_raw(self.target));
        }
    }
}

unsafe extern "system" fn network_changed(context: *const c_void, _: NL_NETWORK_CONNECTIVITY_HINT) {
    // SAFETY: `context` is the `Target` from `Watch::start`, alive until the notification is
    // cancelled. Posting from another thread is allowed.
    unsafe {
        let target = &*context.cast::<Target>();
        let window = HWND(target.window as *mut c_void);
        let _ = PostMessageW(Some(window), target.message, WPARAM(0), LPARAM(0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_states() {
        let power = |flag, percent, line| SYSTEM_POWER_STATUS {
            BatteryFlag: flag,
            BatteryLifePercent: percent,
            ACLineStatus: line,
            ..Default::default()
        };
        assert_eq!(parse_battery(&power(128, 255, 1)), None, "desktop");
        assert_eq!(parse_battery(&power(1, 80, 0)), Some(Battery { percent: 80, charging: false }));
        assert_eq!(parse_battery(&power(8, 40, 1)), Some(Battery { percent: 40, charging: true }));
    }

    #[test]
    fn language_names() {
        let layout = |id: usize| HKL(id as *mut c_void);
        assert_eq!(language_name(layout(0x0409_0409)).as_deref(), Some("ENG"));
        assert_eq!(language_name(layout(0x0401_0401)).as_deref(), Some("ARA"));
    }
    /// A window on another thread, as in another program, gets the request and changes.
    #[test]
    fn language_switches_in_another_thread() {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DispatchMessageW, GetMessageW, MSG, WS_EX_TOOLWINDOW, WS_POPUP,
        };
        if layouts().len() < 2 {
            return; // nothing to switch to on this computer
        }
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // SAFETY: a plain hidden window of a system class, used on this thread only.
            unsafe {
                let class = windows::core::w!("STATIC");
                let hwnd = CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    class,
                    None,
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
                sender.send(hwnd.0 as isize).unwrap();
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    DispatchMessageW(&msg);
                }
            }
        });
        let hwnd = HWND(receiver.recv().unwrap() as *mut c_void);
        for _ in 0..2 {
            let before = layout_of(hwnd);
            next_language(hwnd);
            let changed = (0..100).any(|_| {
                std::thread::sleep(std::time::Duration::from_millis(10));
                layout_of(hwnd) != before
            });
            assert!(changed, "still {before:?}");
        }
    }
}
