//! What the network flyout shows: active adapters, and Wi-Fi networks if there is a radio.

use std::ffi::c_void;

use windows::{
    Win32::{
        Foundation::{HANDLE, WIN32_ERROR},
        NetworkManagement::{
            IpHelper::{
                GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST,
                GetAdaptersAddresses, GetIfEntry2, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211,
                IP_ADAPTER_ADDRESSES_LH, MIB_IF_ROW2,
            },
            Ndis::IfOperStatusUp,
            WiFi::{
                DOT11_AUTH_ALGO_WPA3_SAE, DOT11_AUTH_ALGORITHM, WLAN_AVAILABLE_NETWORK,
                WLAN_AVAILABLE_NETWORK_CONNECTED, WLAN_AVAILABLE_NETWORK_LIST,
                WLAN_CONNECTION_PARAMETERS, WLAN_INTERFACE_INFO_LIST, WLAN_PHY_RADIO_STATE,
                WLAN_PROFILE_INFO, WLAN_PROFILE_INFO_LIST, WLAN_RADIO_STATE, WlanCloseHandle,
                WlanConnect, WlanDeleteProfile, WlanDisconnect, WlanEnumInterfaces, WlanFreeMemory,
                WlanGetAvailableNetworkList, WlanGetProfileList, WlanOpenHandle,
                WlanQueryInterface, WlanScan, WlanSetInterface, WlanSetProfile, dot11_BSS_type_any,
                dot11_radio_state_off, dot11_radio_state_on, wlan_connection_mode_profile,
                wlan_intf_opcode_radio_state,
            },
        },
        Networking::WinSock::{AF_INET, SOCKADDR, SOCKADDR_IN},
    },
    core::{GUID, HSTRING, PCWSTR, PWSTR, Result},
};

#[derive(Debug, Clone, PartialEq)]
pub struct Adapter {
    pub name: String,
    pub hardware: String,
    pub wifi: bool,
    pub address: String,
    pub gateway: Option<String>,
    pub dns: Option<String>,
    pub speed: String,
}

/// Bytes received and sent by the adapter with this index, since it came up.
pub fn traffic(index: u32) -> Option<(u64, u64)> {
    let mut row = MIB_IF_ROW2 { InterfaceIndex: index, ..Default::default() };
    // SAFETY: a valid pointer. The row is looked up by its index.
    unsafe { GetIfEntry2(&mut row) }.ok().ok()?;
    Some((row.InOctets, row.OutOctets))
}

/// Connected adapters, those that lead to the internet first.
pub fn adapters() -> Vec<Adapter> {
    let mut size = 32 * 1024u32;
    let mut buffer: Vec<u64> = Vec::new();
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
    for _ in 0..3 {
        buffer.resize((size as usize).div_ceil(8), 0);
        // SAFETY: the buffer has `size` bytes and is aligned for the structure.
        let result = unsafe {
            GetAdaptersAddresses(
                AF_INET.0.into(),
                flags,
                None,
                Some(buffer.as_mut_ptr().cast()),
                &mut size,
            )
        };
        match result {
            0 => break,
            111 => {} // ERROR_BUFFER_OVERFLOW; `size` has been updated
            _ => return Vec::new(),
        }
    }
    let mut found = Vec::new();
    let mut next = buffer.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    while !next.is_null() {
        // SAFETY: Windows built a list inside the buffer, which outlives this loop.
        let adapter = unsafe { &*next };
        next = adapter.Next;
        found.extend(describe(adapter));
    }
    found.sort_by_key(|adapter| adapter.gateway.is_none());
    found
}

fn describe(adapter: &IP_ADAPTER_ADDRESSES_LH) -> Option<Adapter> {
    let wifi = adapter.IfType == IF_TYPE_IEEE80211;
    if adapter.OperStatus != IfOperStatusUp || !(wifi || adapter.IfType == IF_TYPE_ETHERNET_CSMACD)
    {
        return None;
    }
    // SAFETY: strings and addresses point into the same buffer; null is checked.
    unsafe {
        let address = adapter.FirstUnicastAddress.as_ref()?;
        let gateway = adapter.FirstGatewayAddress.as_ref();
        let dns = adapter.FirstDnsServerAddress.as_ref();
        Some(Adapter {
            name: text(adapter.FriendlyName),
            hardware: text(adapter.Description),
            wifi,
            address: ipv4(address.Address.lpSockaddr)?,
            gateway: gateway.and_then(|gateway| ipv4(gateway.Address.lpSockaddr)),
            dns: dns.and_then(|dns| ipv4(dns.Address.lpSockaddr)),
            speed: speed(adapter.TransmitLinkSpeed),
        })
    }
}

fn text(text: PWSTR) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: a NUL-terminated string from Windows.
    unsafe { String::from_utf16_lossy(text.as_wide()) }
}

/// # Safety
/// `address` is null or points to a socket address of the size its family has.
unsafe fn ipv4(address: *const SOCKADDR) -> Option<String> {
    // SAFETY: as required above; the family is checked before the cast.
    unsafe {
        if address.as_ref()?.sa_family != AF_INET {
            return None;
        }
        let [a, b, c, d] = (*address.cast::<SOCKADDR_IN>()).sin_addr.S_un.S_addr.to_ne_bytes();
        Some(format!("{a}.{b}.{c}.{d}"))
    }
}

fn speed(bits: u64) -> String {
    match bits {
        0 | u64::MAX => String::new(),
        1_000_000_000.. => {
            let text = format!("{:.1}", bits as f64 / 1e9);
            format!("{} Gbps", text.trim_end_matches(".0"))
        }
        _ => format!("{} Mbps", bits / 1_000_000),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WifiNetwork {
    pub name: String,
    /// 0 to 100.
    pub signal: u32,
    pub secured: bool,
    pub connected: bool,
    /// Windows knows the password.
    pub known: bool,
    authentication: DOT11_AUTH_ALGORITHM,
}

/// The first Wi-Fi adapter.
pub struct Wifi {
    handle: HANDLE,
    adapter: GUID,
}

fn check(code: u32) -> Result<()> {
    WIN32_ERROR(code).ok()
}

impl Wifi {
    /// `None` without a Wi-Fi adapter.
    pub fn open() -> Option<Self> {
        let (mut version, mut handle) = (0, HANDLE::default());
        // SAFETY: valid out-pointers. The list is freed, and the handle closed by `Drop`.
        unsafe {
            check(WlanOpenHandle(2, None, &mut version, &mut handle)).ok()?;
            let mut wifi = Self { handle, adapter: GUID::zeroed() };
            let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
            check(WlanEnumInterfaces(handle, None, &mut list)).ok()?;
            let first = (*list).dwNumberOfItems > 0;
            wifi.adapter = (*list).InterfaceInfo[0].InterfaceGuid;
            WlanFreeMemory(list.cast());
            first.then_some(wifi)
        }
    }

    /// Asks for a new search. Results come in over the next seconds.
    pub fn scan(&self) {
        // SAFETY: the handle and the id are ours.
        let result = unsafe { check(WlanScan(self.handle, &self.adapter, None, None, None)) };
        if let Err(error) = result {
            tracing::debug!(%error, "no Wi-Fi scan");
        }
    }

    pub fn networks(&self) -> Vec<WifiNetwork> {
        let mut list: *mut WLAN_AVAILABLE_NETWORK_LIST = std::ptr::null_mut();
        // SAFETY: Windows allocates the list, which has `dwNumberOfItems` entries after its
        // header, and is freed after copying.
        let mut networks: Vec<WifiNetwork> = unsafe {
            let result =
                WlanGetAvailableNetworkList(self.handle, &self.adapter, 0, None, &mut list);
            if check(result).is_err() || list.is_null() {
                return Vec::new();
            }
            let items: *const WLAN_AVAILABLE_NETWORK = (&raw const (*list).Network).cast();
            let count = (*list).dwNumberOfItems as usize;
            let copied =
                std::slice::from_raw_parts(items, count).iter().map(Self::network).collect();
            WlanFreeMemory(list.cast());
            copied
        };
        networks.retain(|network| !network.name.is_empty());
        // The same network once: known networks are listed a second time under their profile.
        networks.sort_by_key(|network| {
            (!network.connected, !network.known, std::cmp::Reverse(network.signal))
        });
        let mut seen = std::collections::HashSet::new();
        networks.retain(|network| seen.insert(network.name.clone()));
        networks
    }

    fn network(raw: &WLAN_AVAILABLE_NETWORK) -> WifiNetwork {
        let length = (raw.dot11Ssid.uSSIDLength as usize).min(raw.dot11Ssid.ucSSID.len());
        WifiNetwork {
            name: String::from_utf8_lossy(&raw.dot11Ssid.ucSSID[..length]).into_owned(),
            signal: raw.wlanSignalQuality,
            secured: raw.bSecurityEnabled.as_bool(),
            connected: raw.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0,
            known: raw.strProfileName[0] != 0,
            authentication: raw.dot11DefaultAuthAlgorithm,
        }
    }

    /// Connects with a password the user typed, or with what Windows remembers.
    pub fn connect(&self, network: &WifiNetwork, password: Option<&str>) -> Result<()> {
        if !network.known {
            let xml = HSTRING::from(profile(network, password));
            let mut reason = 0;
            // SAFETY: the string outlives the call; `reason` is a valid out-pointer.
            check(unsafe {
                WlanSetProfile(self.handle, &self.adapter, 0, &xml, None, true, None, &mut reason)
            })?;
        }
        let name = HSTRING::from(&network.name);
        let parameters = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: PCWSTR(name.as_ptr()),
            dot11BssType: dot11_BSS_type_any,
            ..Default::default()
        };
        // SAFETY: the structure and its string outlive the call.
        check(unsafe { WlanConnect(self.handle, &self.adapter, &parameters, None) })
    }

    pub fn disconnect(&self) -> Result<()> {
        // SAFETY: the handle and the id are ours.
        check(unsafe { WlanDisconnect(self.handle, &self.adapter, None) })
    }

    /// Networks Windows has a password or other settings for.
    pub fn known(&self) -> Vec<String> {
        let mut list: *mut WLAN_PROFILE_INFO_LIST = std::ptr::null_mut();
        // SAFETY: Windows allocates the list, which has `dwNumberOfItems` entries after its
        // header, and is freed after copying.
        unsafe {
            let result = WlanGetProfileList(self.handle, &self.adapter, None, &mut list);
            if check(result).is_err() || list.is_null() {
                return Vec::new();
            }
            let items: *const WLAN_PROFILE_INFO = (&raw const (*list).ProfileInfo).cast();
            let count = (*list).dwNumberOfItems as usize;
            let names = std::slice::from_raw_parts(items, count)
                .iter()
                .map(|profile| {
                    let name = &profile.strProfileName;
                    let end = name.iter().position(|unit| *unit == 0).unwrap_or(name.len());
                    String::from_utf16_lossy(&name[..end])
                })
                .collect();
            WlanFreeMemory(list.cast());
            names
        }
    }

    pub fn forget(&self, name: &str) -> Result<()> {
        // SAFETY: the string outlives the call.
        check(unsafe { WlanDeleteProfile(self.handle, &self.adapter, &HSTRING::from(name), None) })
    }

    pub fn is_on(&self) -> bool {
        let (mut size, mut data) = (0, std::ptr::null_mut::<c_void>());
        // SAFETY: Windows allocates a WLAN_RADIO_STATE, which is freed after reading.
        unsafe {
            let code = wlan_intf_opcode_radio_state;
            let result = WlanQueryInterface(
                self.handle,
                &self.adapter,
                code,
                None,
                &mut size,
                &mut data,
                None,
            );
            if check(result).is_err() || data.is_null() {
                return true;
            }
            let state = &*data.cast::<WLAN_RADIO_STATE>();
            let count = (state.dwNumberOfPhys as usize).min(state.PhyRadioState.len());
            let on = state.PhyRadioState[..count]
                .iter()
                .any(|radio| radio.dot11SoftwareRadioState == dot11_radio_state_on);
            WlanFreeMemory(data);
            on
        }
    }

    pub fn switch(&self, on: bool) -> Result<()> {
        let radio = WLAN_PHY_RADIO_STATE {
            dwPhyIndex: 0,
            dot11SoftwareRadioState: if on { dot11_radio_state_on } else { dot11_radio_state_off },
            dot11HardwareRadioState: Default::default(),
        };
        // SAFETY: pointer and size describe `radio`.
        check(unsafe {
            WlanSetInterface(
                self.handle,
                &self.adapter,
                wlan_intf_opcode_radio_state,
                size_of_val(&radio) as u32,
                (&raw const radio).cast(),
                None,
            )
        })
    }
}

impl Drop for Wifi {
    fn drop(&mut self) {
        // SAFETY: opened by us, closed once.
        unsafe { WlanCloseHandle(self.handle, None) };
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The XML that Windows stores for a network.
fn profile(network: &WifiNetwork, password: Option<&str>) -> String {
    let name = escape(&network.name);
    let security = match password {
        Some(password) => {
            let kind = if network.authentication == DOT11_AUTH_ALGO_WPA3_SAE {
                "WPA3SAE"
            } else {
                "WPA2PSK"
            };
            format!(
                "<authEncryption><authentication>{kind}</authentication>\
                 <encryption>AES</encryption><useOneX>false</useOneX></authEncryption>\
                 <sharedKey><keyType>passPhrase</keyType><protected>false</protected>\
                 <keyMaterial>{}</keyMaterial></sharedKey>",
                escape(password)
            )
        }
        None => "<authEncryption><authentication>open</authentication>\
                 <encryption>none</encryption><useOneX>false</useOneX></authEncryption>"
            .into(),
    };
    format!(
        "<?xml version=\"1.0\"?>\
         <WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\">\
         <name>{name}</name><SSIDConfig><SSID><name>{name}</name></SSID></SSIDConfig>\
         <connectionType>ESS</connectionType><connectionMode>auto</connectionMode>\
         <MSM><security>{security}</security></MSM></WLANProfile>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_speeds() {
        assert_eq!(speed(1_000_000_000), "1 Gbps");
        assert_eq!(speed(2_500_000_000), "2.5 Gbps");
        assert_eq!(speed(866_700_000), "866 Mbps");
        assert_eq!(speed(u64::MAX), "");
    }

    #[test]
    fn connected_adapters_have_addresses() {
        for adapter in adapters() {
            assert!(!adapter.name.is_empty());
            assert_eq!(adapter.address.split('.').count(), 4, "{adapter:?}");
        }
    }

    #[test]
    fn names_cannot_break_the_profile() {
        let network = WifiNetwork {
            name: "a<b>&\"c".into(),
            signal: 50,
            secured: true,
            connected: false,
            known: false,
            authentication: Default::default(),
        };
        let xml = profile(&network, Some("p&w"));
        assert!(xml.contains("<name>a&lt;b&gt;&amp;&quot;c</name>"));
        assert!(xml.contains("<keyMaterial>p&amp;w</keyMaterial>"));
    }
}
