use std::{net::Ipv4Addr, sync::Arc};

use anyhow::{Context, Result, bail};
use rs_system::netinfo::{Wifi, WifiNetwork, adapters, traffic};
use windows::{
    Networking::{
        Connectivity::NetworkInformation,
        NetworkOperators::{
            NetworkOperatorTetheringManager, TetheringOperationStatus, TetheringOperationalState,
        },
    },
    Win32::Networking::WinInet::{
        INTERNET_OPTION_PER_CONNECTION_OPTION, INTERNET_OPTION_REFRESH,
        INTERNET_OPTION_SETTINGS_CHANGED, INTERNET_PER_CONN, INTERNET_PER_CONN_AUTOCONFIG_URL,
        INTERNET_PER_CONN_FLAGS, INTERNET_PER_CONN_OPTION_LISTW, INTERNET_PER_CONN_OPTIONW,
        INTERNET_PER_CONN_OPTIONW_0, INTERNET_PER_CONN_PROXY_BYPASS,
        INTERNET_PER_CONN_PROXY_SERVER, InternetQueryOptionW, InternetSetOptionW,
    },
    core::{HSTRING, PWSTR},
};

use super::{Flag, Hive, Sheet, children, names, size_text};
use crate::{
    admin::{self, Task},
    model::{After, Page, Place, Row},
    sys, wmi,
};

/// As many as anyone wants to read.
const MOST: usize = 20;

pub fn rows() -> Vec<Row> {
    let mut rows = Vec::new();
    let adapters = adapters();
    let online = adapters.iter().find(|adapter| adapter.gateway.is_some());
    rows.push(match online {
        Some(adapter) => {
            let glyph = if adapter.wifi { '\u{E701}' } else { '\u{E839}' };
            Row::new(glyph, adapter.name.clone())
                .about(format!("{}  ·  {}", adapter.address, adapter.speed))
                .text("Connected")
        }
        None => Row::new('\u{F384}', "Not connected").about("No way to the internet"),
    });
    rows[0].group = Some("Now");
    let mut pages = children(
        Page::Network,
        &[
            (Page::Wifi, "Connect, known networks"),
            (Page::Ethernet, "Addresses, DNS, metered, public or private"),
            (Page::Vpn, "Add, connect, manage"),
            (Page::Hotspot, "Share the internet of this computer"),
            (Page::Proxy, "Between this computer and the internet"),
            (Page::Dialup, "Connections with a modem"),
            (Page::AdvancedNetwork, "Sharing, data usage, reset"),
        ],
    );
    if let Some(first) = pages.first_mut() {
        first.group = Some("Settings");
    }
    rows.extend(pages);
    rows.push(Row::new('\u{E90F}', "No internet").group("Help").go(Page::Troubleshoot));
    rows
}

pub fn wifi_page() -> Vec<Row> {
    let Some(wifi) = Wifi::open() else {
        return vec![
            Row::new('\u{E701}', "This computer has no Wi-Fi adapter"),
            Row::new('\u{E839}', "Ethernet & adapters").group("Related").go(Page::Ethernet),
        ];
    };
    let mut rows = wifi_rows(&wifi);
    rows.push(
        Row::new('\u{E701}', "Known networks")
            .group("More")
            .about(format!("{} networks", wifi.known().len()))
            .go(Page::KnownWifi),
    );
    rows.push(Row::new('\u{E839}', "Properties of the adapter").go(Page::Ethernet));
    rows
}

pub fn known_rows() -> Vec<Row> {
    let names = Wifi::open().map(|wifi| wifi.known()).unwrap_or_default();
    if names.is_empty() {
        return vec![Row::new('\u{E701}', "Windows knows no network yet")];
    }
    names
        .into_iter()
        .map(|name| {
            let own = name.clone();
            Row::new('\u{E701}', name.clone()).confirm(
                "Forget",
                &format!("Forget {name}?"),
                "The password has to be typed again to connect.",
                move || {
                    let wifi = Wifi::open().context("The Wi-Fi adapter is gone")?;
                    wifi.forget(&own)?;
                    Ok(After::Reload)
                },
            )
        })
        .collect()
}

fn wifi_rows(wifi: &Wifi) -> Vec<Row> {
    let on = wifi.is_on();
    let mut rows = vec![Row::new('\u{E701}', "Wi-Fi").switch(on, |on| {
        let Some(wifi) = Wifi::open() else { bail!("The Wi-Fi adapter is gone") };
        Ok(wifi.switch(on)?)
    })];
    if on {
        // The answer comes with the next look at this page.
        wifi.scan();
        rows.extend(wifi.networks().into_iter().take(MOST).map(network_row));
    }
    rows
}

fn network_row(network: WifiNetwork) -> Row {
    let about = match (network.connected, network.known, network.secured) {
        (true, ..) => "Connected",
        (_, true, _) => "Known",
        (.., true) => "Secured",
        _ => "Open to everyone",
    };
    let row = Row::new(if network.secured { '\u{E72E}' } else { '\u{E701}' }, &network.name)
        .about(format!("{about}, signal {}%", network.signal));
    if network.connected {
        return row.button("Disconnect", || {
            if let Some(wifi) = Wifi::open() {
                wifi.disconnect()?;
            }
            Ok(After::Reload)
        });
    }
    row.button("Connect", move || {
        let network = network.clone();
        if network.known || !network.secured {
            return connect(&network, None);
        }
        Ok(After::Ask {
            title: format!("Connect to {}", network.name),
            hint: "Password of the network".into(),
            secret: true,
            answer: Arc::new(move |password| {
                if password.len() < 8 {
                    bail!("The password has at least 8 characters");
                }
                connect(&network, Some(password))
            }),
        })
    })
}

fn connect(network: &WifiNetwork, password: Option<&str>) -> anyhow::Result<After> {
    let Some(wifi) = Wifi::open() else { bail!("The Wi-Fi adapter is gone") };
    wifi.connect(network, password)?;
    Ok(After::Tell(format!("Connecting to {}", network.name)))
}

// Adapters

struct Card {
    /// Such as `{12345678-...}`.
    id: String,
    name: String,
    hardware: String,
    index: String,
    on: bool,
    connected: bool,
    speed: u64,
    mac: String,
    driver: String,
}

fn cards() -> Vec<Card> {
    let list = wmi::list(
        r"ROOT\StandardCimv2",
        "MSFT_NetAdapter",
        &[
            "InterfaceGuid",
            "Name",
            "InterfaceDescription",
            "InterfaceIndex",
            "InterfaceAdminStatus",
            "MediaConnectState",
            "ReceiveLinkSpeed",
            "PermanentAddress",
            "DriverVersionString",
            "Hidden",
        ],
        "",
    );
    list.into_iter()
        .filter(|card| {
            card["Hidden"].starts_with(['0', 'F', 'f']) && !card["InterfaceGuid"].is_empty()
        })
        .map(|card| Card {
            id: card["InterfaceGuid"].clone(),
            name: card["Name"].clone(),
            hardware: card["InterfaceDescription"].clone(),
            index: card["InterfaceIndex"].clone(),
            on: card["InterfaceAdminStatus"] == "1",
            connected: card["MediaConnectState"] == "1",
            speed: card["ReceiveLinkSpeed"].parse().unwrap_or(0),
            mac: card["PermanentAddress"].clone(),
            driver: card["DriverVersionString"].clone(),
        })
        .collect()
}

pub fn ethernet_rows() -> Vec<Row> {
    let mut rows: Vec<Row> = cards()
        .into_iter()
        .map(|card| {
            let state = match (card.on, card.connected) {
                (false, _) => "Switched off",
                (_, true) => "Connected",
                _ => "Not connected",
            };
            Row::new('\u{E839}', card.name)
                .about(format!("{}  ·  {state}", card.hardware))
                .go_to(Page::Adapter, &card.id)
        })
        .collect();
    if let Some(first) = rows.first_mut() {
        first.group = Some("Adapters");
    }
    if rows.is_empty() {
        rows.push(Row::new('\u{E839}', "This computer has no network adapter"));
    }
    rows.push(
        Row::new('\u{E839}', "Network connections")
            .group("More")
            .about("Bridges and other rare things")
            .open("ncpa.cpl", ""),
    );
    rows
}

const PROFILES: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\NetworkList\Profiles";
const COSTS: &str = r"SOFTWARE\Microsoft\DusmSvc\Profiles";

/// The network an adapter is in: its key among the profiles, its name and whether it is trusted.
fn network_of(index: &str) -> Option<(String, String, bool)> {
    let list = wmi::list(
        r"ROOT\StandardCimv2",
        "MSFT_NetConnectionProfile",
        &["Name", "InstanceID", "NetworkCategory", "InterfaceIndex"],
        "",
    );
    let own = list.into_iter().find(|network| network["InterfaceIndex"] == index)?;
    // The profile has the same name in the registry.
    let known = Hive::Machine.number(&format!(r"{PROFILES}\{}", own["InstanceID"]), "Category");
    let private = known.map_or(own["NetworkCategory"] == "1", |category| category == 1);
    Some((own["InstanceID"].clone(), own["Name"].clone(), private))
}

/// Used by the copy of this program with administrator rights.
pub fn trust_network(id: &str, private: bool) -> Result<()> {
    // It goes into a question to WMI, so nothing else may be in it.
    if !id.bytes().all(|byte| byte.is_ascii_hexdigit() || b"{}-".contains(&byte)) {
        bail!("not a network");
    }
    let which = format!("WHERE InstanceID='{id}'");
    wmi::change(
        r"ROOT\StandardCimv2",
        "MSFT_NetConnectionProfile",
        &which,
        "NetworkCategory",
        private.into(),
    )
}

fn netsh(words: &[&str]) -> Task {
    let mut all = vec!["netsh.exe", "interface"];
    all.extend(words);
    Task::run(&all)
}

/// `192.168.1.5/24 192.168.1.1` as address, mask and router.
fn parse_address(text: &str) -> Option<(Ipv4Addr, Ipv4Addr, Option<Ipv4Addr>)> {
    let mut words = text.split_whitespace();
    let (address, bits) = words.next()?.split_once('/')?;
    let bits: u32 = bits.parse().ok().filter(|bits| (1..=32).contains(bits))?;
    let mask = Ipv4Addr::from(u32::MAX << (32 - bits));
    let router = match words.next() {
        Some(router) => Some(router.parse().ok()?),
        None => None,
    };
    words.next().is_none().then_some((address.parse().ok()?, mask, router))
}

const SERVERS: [(&str, &[&str]); 5] = [
    ("Automatic", &[]),
    ("Cloudflare (1.1.1.1)", &["1.1.1.1", "1.0.0.1"]),
    ("Google (8.8.8.8)", &["8.8.8.8", "8.8.4.4"]),
    ("Quad9 (9.9.9.9)", &["9.9.9.9", "149.112.112.112"]),
    ("AdGuard (94.140.14.14)", &["94.140.14.14", "94.140.15.15"]),
];

fn set_dns(name: &str, servers: &[&str]) -> Result<()> {
    let own = format!("name={name}");
    if servers.is_empty() {
        return admin::ask(&[netsh(&["ipv4", "set", "dnsservers", &own, "source=dhcp"])]);
    }
    let mut tasks = Vec::new();
    for (index, server) in servers.iter().enumerate() {
        let address = format!("address={server}");
        tasks.push(if index == 0 {
            netsh(&["ipv4", "set", "dnsservers", &own, "source=static", &address, "validate=no"])
        } else {
            netsh(&["ipv4", "add", "dnsservers", &own, &address, "validate=no"])
        });
    }
    admin::ask(&tasks)
}

pub fn adapter(id: &str) -> Sheet {
    let Some(card) = cards().into_iter().find(|card| card.id == id) else {
        return vec![Row::new('\u{E839}', "This adapter is gone")].into();
    };
    let name = card.name.clone();
    let mut rows = vec![{
        let own = name.clone();
        Row::new('\u{E7E8}', "Adapter").about(card.hardware.clone()).admin().switch(
            card.on,
            move |on| {
                let own = format!("name={own}");
                let state = if on { "admin=enabled" } else { "admin=disabled" };
                admin::ask(&[netsh(&["set", "interface", &own, state])])
            },
        )
    }];
    if let Some((key, network, private)) = network_of(&card.index) {
        rows.push(
            Row::new('\u{E774}', "Kind of network")
                .group("Network")
                .about(format!("{network}. In a private one others can see this computer"))
                .admin()
                .choice(names(&["Public", "Private"]), Some(usize::from(private)), move |index| {
                    let kind = if index == 1 { "private" } else { "public" };
                    admin::ask(&[Task::Network(key.clone(), kind.into())])
                }),
        );
    }
    let cost = format!(r"{COSTS}\{}\*", card.id);
    let metered = Hive::Machine.number(&cost, "UserCost") == Some(2);
    rows.push(
        Row::new('\u{EC4A}', "Metered connection")
            .about("Windows and some apps load less over it")
            .admin()
            .switch(metered, move |on| {
                admin::ask(&[
                    Task::number(&cost, "UserCost", if on { 2 } else { 0 }),
                    Task::run(&["net.exe", "stop", "DusmSvc", "/y"]),
                    Task::run(&["net.exe", "start", "DusmSvc"]),
                ])
            }),
    );

    let tcp = format!(r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\{}", card.id);
    let dhcp = Hive::Machine.number(&tcp, "EnableDHCP") != Some(0);
    let now = adapters().into_iter().find(|adapter| adapter.name == name);
    let own = name.clone();
    rows.push(
        Row::new('\u{E968}', "Address")
            .group("Address")
            .about(match &now {
                Some(now) => {
                    format!("{}, {}", now.address, if dhcp { "from the router" } else { "fixed" })
                }
                None => "None at the moment".into(),
            })
            .admin()
            .ask("Set", "Fixed address and router", "192.168.1.50/24 192.168.1.1", move |text| {
                let (address, mask, router) = parse_address(text)
                    .context("Address, a slash with the bits of the mask, and the router")?;
                let own = format!("name={own}");
                let (address, mask) = (format!("address={address}"), format!("mask={mask}"));
                let router = router.map(|router| format!("gateway={router}"));
                let mut words =
                    vec!["ipv4", "set", "address", &own, "source=static", &address, &mask];
                words.extend(router.as_deref());
                admin::ask(&[netsh(&words)])?;
                Ok(After::Reload)
            }),
    );
    if !dhcp {
        let own = name.clone();
        rows.push(Row::new('\u{E72C}', "Get the address from the router").admin().button(
            "Automatic",
            move || {
                let own = format!("name={own}");
                admin::ask(&[netsh(&["ipv4", "set", "address", &own, "source=dhcp"])])?;
                Ok(After::Reload)
            },
        ));
    }
    let fixed = Hive::Machine.text(&tcp, "NameServer").unwrap_or_default();
    let first = fixed.split([',', ' ']).next().unwrap_or_default().to_owned();
    let at = SERVERS.iter().position(|(_, servers)| match servers.first() {
        None => first.is_empty(),
        Some(server) => *server == first,
    });
    let (own, other) = (name.clone(), name.clone());
    rows.push(
        Row::new('\u{E8D2}', "Name server (DNS)")
            .about(if fixed.is_empty() {
                now.as_ref().and_then(|now| now.dns.clone()).unwrap_or_default()
            } else {
                fixed.replace(',', ", ")
            })
            .admin()
            .choice(
                SERVERS.iter().map(|(name, _)| (*name).to_owned()).collect(),
                at,
                move |index| set_dns(&own, SERVERS[index].1),
            ),
    );
    rows.push(Row::new('\u{E8D2}', "Another name server").admin().ask(
        "Set",
        "One or two name servers",
        "1.1.1.1 1.0.0.1",
        move |text| {
            let servers: Vec<&str> =
                text.split([' ', ',']).filter(|word| !word.is_empty()).collect();
            let valid = servers.iter().all(|server| server.parse::<Ipv4Addr>().is_ok());
            if servers.is_empty() || servers.len() > 4 || !valid {
                bail!("Addresses such as 1.1.1.1");
            }
            set_dns(&other, &servers)?;
            Ok(After::Reload)
        },
    ));

    let (received, sent) = card.index.parse().ok().and_then(traffic).unwrap_or_default();
    let mut report = String::new();
    let mut fact = |glyph, title: &str, text: String| {
        report += &format!("{title}\t{text}\n");
        rows.push(Row::new(glyph, title).text(text));
    };
    fact('\u{EC4A}', "Link speed", format!("{} Mbps", card.speed / 1_000_000));
    fact('\u{E896}', "Received", size_text(received));
    fact('\u{E898}', "Sent", size_text(sent));
    if let Some(router) = now.and_then(|now| now.gateway) {
        fact('\u{E8AB}', "Router", router);
    }
    let pairs: Vec<String> = card
        .mac
        .as_bytes()
        .chunks(2)
        .map(|two| String::from_utf8_lossy(two).into_owned())
        .collect();
    fact('\u{E8EC}', "Physical address (MAC)", pairs.join(":"));
    fact('\u{E950}', "Driver", card.driver.clone());
    let first_fact = rows.len() - if report.lines().count() == 6 { 6 } else { 5 };
    rows[first_fact].group = Some("Properties");
    rows.push(Row::new('\u{E8C8}', "Copy these properties").button("Copy", move || {
        rs_ui::clipboard::set_text(&report)?;
        Ok(After::Tell("Copied".into()))
    }));
    let own = name.clone();
    let place = card.id.clone();
    rows.push(Row::new('\u{E8AC}', "Name of the adapter").admin().ask(
        "Rename",
        "New name of the adapter",
        "Name",
        move |new| {
            let new = new.trim();
            if new.is_empty() || new.contains(['"', '\\', '/', ':', '*', '?', '<', '>', '|']) {
                bail!("It needs a name without signs such as / or *");
            }
            let (own, new) = (format!("name={own}"), format!("newname={new}"));
            admin::ask(&[netsh(&["set", "interface", &own, &new])])?;
            Ok(After::Go(Place { page: Page::Adapter, item: place.clone() }))
        },
    ));
    Sheet { rows, title: Some(name) }
}

// VPN and modems

/// Names of connections in the phone book of Windows.
fn phone_book() -> Vec<String> {
    let Ok(roaming) = std::env::var("APPDATA") else { return Vec::new() };
    let file = format!(r"{roaming}\Microsoft\Network\Connections\Pbk\rasphone.pbk");
    let text = std::fs::read(file).unwrap_or_default();
    let text = String::from_utf8_lossy(&text).into_owned();
    text.lines()
        .filter_map(|line| line.trim().strip_prefix('[')?.strip_suffix(']').map(str::to_owned))
        .collect()
}

fn connection_rows(names: Vec<String>) -> Vec<Row> {
    let said = sys::run("rasdial.exe", &[]).unwrap_or_default();
    let mut rows = Vec::new();
    for name in names {
        let on = said.lines().any(|line| line.trim() == name);
        let (own, remove) = (name.clone(), name.clone());
        rows.push(
            Row::new('\u{E705}', name.clone()).text(if on { "Connected" } else { "" }).button(
                if on { "Disconnect" } else { "Connect" },
                move || {
                    if on {
                        sys::run("rasdial.exe", &[&own, "/disconnect"])?;
                        return Ok(After::Reload);
                    }
                    // Windows asks for the name and the password itself.
                    rs_ui::shell::launch_with("rasphone.exe", &format!("-d \"{own}\""))?;
                    Ok(After::Stay)
                },
            ),
        );
        rows.push(Row::new('\u{E74D}', format!("Remove {name}")).confirm(
            "Remove",
            &format!("Remove {name}?"),
            "It has to be set up again before it can be used.",
            move || {
                rs_ui::shell::launch_with("rasphone.exe", &format!("-r \"{remove}\""))?;
                Ok(After::Reload)
            },
        ));
    }
    rows
}

pub fn vpn_rows() -> Vec<Row> {
    const VPN: &str =
        r"SYSTEM\CurrentControlSet\Services\RasMan\Parameters\Config\VpnCostedNetworkSettings";
    let mut rows = vec![
        Row::new('\u{E710}', "Add a VPN")
            .group("Connections")
            .about("Windows asks for the server and the name")
            .open("rasphone.exe", "-a"),
    ];
    rows.extend(connection_rows(phone_book()));
    rows.push(
        Flag::machine(VPN, "NoCostedNetwork").values(0, 1).on_by_default().row(
            Row::new('\u{EC4A}', "Allow VPN over metered networks").group("For all connections"),
        ),
    );
    rows.push(
        Flag::machine(VPN, "NoRoamingNetwork")
            .values(0, 1)
            .on_by_default()
            .row(Row::new('\u{E909}', "Allow VPN while roaming")),
    );
    rows
}

pub fn dialup_rows() -> Vec<Row> {
    vec![
        Row::new('\u{E710}', "Set up a new connection")
            .about("With a modem or a name and a password")
            .open("rasphone.exe", "-a"),
        Row::new('\u{E717}', "All connections").open("rasphone.exe", ""),
        Row::new('\u{E717}', "Phone and modem").group("Related").open("telephon.cpl", ""),
        Row::new('\u{E705}', "VPN").go(Page::Vpn),
    ]
}

// Mobile hotspot

fn tethering() -> windows::core::Result<NetworkOperatorTetheringManager> {
    let profile = NetworkInformation::GetInternetConnectionProfile()?;
    NetworkOperatorTetheringManager::CreateFromConnectionProfile(&profile)
}

fn set_hotspot(on: bool) -> Result<()> {
    rs_system::com::apart(|| switch_hotspot(on)).context("no thread")?
}

fn switch_hotspot(on: bool) -> Result<()> {
    let manager = tethering().context("There is no internet to share")?;
    let result = if on {
        manager.StartTetheringAsync()?.join()?
    } else {
        manager.StopTetheringAsync()?.join()?
    };
    if result.Status()? != TetheringOperationStatus::Success {
        let said = result.AdditionalErrorMessage()?.to_string_lossy();
        bail!("Windows could not do it. {said}");
    }
    Ok(())
}

fn configure_hotspot(name: Option<&str>, password: Option<&str>) -> Result<()> {
    rs_system::com::apart(|| describe_hotspot(name, password)).context("no thread")?
}

fn describe_hotspot(name: Option<&str>, password: Option<&str>) -> Result<()> {
    let manager = tethering().context("There is no internet to share")?;
    let access = manager.GetCurrentAccessPointConfiguration()?;
    if let Some(name) = name {
        access.SetSsid(&HSTRING::from(name))?;
    }
    if let Some(password) = password {
        access.SetPassphrase(&HSTRING::from(password))?;
    }
    manager.ConfigureAccessPointAsync(&access)?.join()?;
    Ok(())
}

pub fn hotspot_rows() -> Vec<Row> {
    let Ok(manager) = tethering() else {
        let reason = if Wifi::open().is_none() {
            "A hotspot needs a Wi-Fi adapter"
        } else {
            "There is no internet connection to share"
        };
        return vec![
            Row::new('\u{E88A}', reason),
            Row::new('\u{E839}', "Ethernet & adapters").group("Related").go(Page::Ethernet),
        ];
    };
    let on = manager
        .TetheringOperationalState()
        .is_ok_and(|state| state == TetheringOperationalState::On);
    let clients = manager.ClientCount().unwrap_or(0);
    let access = manager.GetCurrentAccessPointConfiguration();
    let name = access.and_then(|access| access.Ssid()).map(|name| name.to_string_lossy());
    vec![
        Row::new('\u{E88A}', "Mobile hotspot")
            .about(if on {
                format!("{clients} devices are connected")
            } else {
                "Others can use the internet of this computer over Wi-Fi".into()
            })
            .switch(on, set_hotspot),
        Row::new('\u{E8AC}', "Name of the network")
            .group("Network")
            .about(name.unwrap_or_default())
            .ask("Change", "Name of the network", "Name", |name| {
                if name.trim().is_empty() || name.len() > 32 {
                    bail!("Up to 32 letters");
                }
                configure_hotspot(Some(name.trim()), None)?;
                Ok(After::Reload)
            }),
        Row::new('\u{E8D7}', "Password").button("Change", || {
            Ok(After::Ask {
                title: "Password of the hotspot".into(),
                hint: "At least 8 characters".into(),
                secret: true,
                answer: Arc::new(|password| {
                    if !(8..=63).contains(&password.len()) {
                        bail!("From 8 to 63 characters");
                    }
                    configure_hotspot(None, Some(password))?;
                    Ok(After::Tell("The hotspot has a new password".into()))
                }),
            })
        }),
    ]
}

// Proxy

const DIRECT: u32 = 1;
const PROXY: u32 = 2;
const SCRIPT: u32 = 4;
const DETECT: u32 = 8;

struct ProxySettings {
    flags: u32,
    server: String,
    bypass: String,
    script: String,
}

fn option(what: INTERNET_PER_CONN) -> INTERNET_PER_CONN_OPTIONW {
    INTERNET_PER_CONN_OPTIONW { dwOption: what, ..Default::default() }
}

fn proxy() -> Result<ProxySettings> {
    let mut options = [
        option(INTERNET_PER_CONN_FLAGS),
        option(INTERNET_PER_CONN_PROXY_SERVER),
        option(INTERNET_PER_CONN_PROXY_BYPASS),
        option(INTERNET_PER_CONN_AUTOCONFIG_URL),
    ];
    let mut size = size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32;
    let mut list = INTERNET_PER_CONN_OPTION_LISTW {
        dwSize: size,
        dwOptionCount: options.len() as u32,
        pOptions: options.as_mut_ptr(),
        ..Default::default()
    };
    // SAFETY: the list and its options outlive the call. The texts are ours to free.
    unsafe {
        let out = Some((&raw mut list).cast());
        InternetQueryOptionW(None, INTERNET_OPTION_PER_CONNECTION_OPTION, out, &mut size)?;
        let text = |option: &INTERNET_PER_CONN_OPTIONW| {
            let text: PWSTR = option.Value.pszValue;
            if text.is_null() {
                return String::new();
            }
            let copy = String::from_utf16_lossy(text.as_wide());
            let memory = windows::Win32::Foundation::HGLOBAL(text.0.cast());
            let _ = windows::Win32::Foundation::GlobalFree(Some(memory));
            copy
        };
        Ok(ProxySettings {
            flags: options[0].Value.dwValue,
            server: text(&options[1]),
            bypass: text(&options[2]),
            script: text(&options[3]),
        })
    }
}

fn set_proxy(change: impl FnOnce(&mut ProxySettings)) -> Result<()> {
    let mut settings = proxy()?;
    change(&mut settings);
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let mut texts = [units(&settings.server), units(&settings.bypass), units(&settings.script)];
    let kinds = [
        INTERNET_PER_CONN_PROXY_SERVER,
        INTERNET_PER_CONN_PROXY_BYPASS,
        INTERNET_PER_CONN_AUTOCONFIG_URL,
    ];
    let mut options = vec![INTERNET_PER_CONN_OPTIONW {
        dwOption: INTERNET_PER_CONN_FLAGS,
        Value: INTERNET_PER_CONN_OPTIONW_0 { dwValue: settings.flags | DIRECT },
    }];
    for (kind, text) in kinds.into_iter().zip(&mut texts) {
        options.push(INTERNET_PER_CONN_OPTIONW {
            dwOption: kind,
            Value: INTERNET_PER_CONN_OPTIONW_0 { pszValue: PWSTR(text.as_mut_ptr()) },
        });
    }
    let size = size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32;
    let list = INTERNET_PER_CONN_OPTION_LISTW {
        dwSize: size,
        dwOptionCount: options.len() as u32,
        pOptions: options.as_mut_ptr(),
        ..Default::default()
    };
    // SAFETY: the list, its options and their texts outlive the call. The other two calls tell
    // running programs.
    unsafe {
        let data = Some((&raw const list).cast());
        InternetSetOptionW(None, INTERNET_OPTION_PER_CONNECTION_OPTION, data, size)?;
        InternetSetOptionW(None, INTERNET_OPTION_SETTINGS_CHANGED, None, 0)?;
        InternetSetOptionW(None, INTERNET_OPTION_REFRESH, None, 0)?;
    }
    Ok(())
}

fn proxy_flag(row: Row, now: u32, flag: u32) -> Row {
    row.switch(now & flag != 0, move |on| {
        set_proxy(|settings| {
            settings.flags = if on { settings.flags | flag } else { settings.flags & !flag };
        })
    })
}

pub fn proxy_rows() -> Vec<Row> {
    let settings = match proxy() {
        Ok(settings) => settings,
        Err(error) => return vec![Row::new('\u{E8F1}', format!("Windows does not tell: {error}"))],
    };
    let or_none = |text: &str| if text.is_empty() { "None".to_owned() } else { text.to_owned() };
    vec![
        proxy_flag(
            Row::new('\u{E721}', "Detect settings by itself").group("Automatic"),
            settings.flags,
            DETECT,
        ),
        proxy_flag(Row::new('\u{E943}', "Use a setup script"), settings.flags, SCRIPT),
        Row::new('\u{E943}', "Address of the script").about(or_none(&settings.script)).ask(
            "Set",
            "Address of the setup script",
            "http://proxy.example/setup.pac",
            |text| {
                let text = text.trim().to_owned();
                set_proxy(|settings| {
                    let on = !text.is_empty();
                    settings.flags =
                        if on { settings.flags | SCRIPT } else { settings.flags & !SCRIPT };
                    settings.script = text;
                })?;
                Ok(After::Reload)
            },
        ),
        proxy_flag(
            Row::new('\u{E8F1}', "Use a proxy server").group("By hand"),
            settings.flags,
            PROXY,
        ),
        Row::new('\u{E968}', "Server and port").about(or_none(&settings.server)).ask(
            "Set",
            "Server and port",
            "192.168.1.1:8080",
            |text| {
                let text = text.trim().to_owned();
                let port = text.rsplit_once(':').and_then(|(_, port)| port.parse::<u16>().ok());
                if !text.is_empty() && port.is_none() {
                    bail!("The server, a colon and the port");
                }
                set_proxy(|settings| settings.server = text)?;
                Ok(After::Reload)
            },
        ),
        Row::new('\u{E8D7}', "Not for these addresses").about(or_none(&settings.bypass)).ask(
            "Set",
            "Addresses without the proxy",
            "*.example.com;<local>",
            |text| {
                let text = text.trim().to_owned();
                set_proxy(|settings| settings.bypass = text)?;
                Ok(After::Reload)
            },
        ),
    ]
}

// Everything else

fn sharing_row(title: &str, about: &str, group: &'static str) -> Row {
    let set = move |on: bool| {
        let enable = if on { "enable=yes" } else { "enable=no" };
        // Only at home. In a café nobody should see this computer.
        admin::ask(&[Task::run(&[
            "netsh.exe",
            "advfirewall",
            "firewall",
            "set",
            "rule",
            group,
            "profile=private",
            "new",
            enable,
        ])])
    };
    let on = firewall_group_on(group.trim_start_matches("group="));
    Row::new('\u{E716}', title).about(about).admin().switch(on, set)
}

/// Whether a rule of this group lets something in on private networks.
fn firewall_group_on(group: &str) -> bool {
    const RULES: &str =
        r"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\FirewallRules";
    let wanted = format!("|EmbedCtxt={group}|");
    sys::values(Hive::Machine.root(), RULES).iter().any(|name| {
        let rule = Hive::Machine.text(RULES, name).unwrap_or_default();
        rule.contains(&wanted)
            && rule.contains("|Active=TRUE|")
            && rule.contains("|Dir=In|")
            && (rule.contains("|Profile=Private|") || !rule.contains("|Profile="))
    })
}

pub fn advanced_rows() -> Vec<Row> {
    vec![
        Row::new('\u{E839}', "Network adapters").group("Hardware").go(Page::Ethernet),
        Row::new('\u{EC4A}', "Data usage").go(Page::DataUsage),
        sharing_row(
            "Network discovery",
            "Find other computers, and be found. On private networks",
            "group=@FirewallAPI.dll,-32752",
        )
        .group("Sharing"),
        sharing_row(
            "File and printer sharing",
            "Others can open shared folders. On private networks",
            "group=@FirewallAPI.dll,-28502",
        ),
        Row::new('\u{E8B7}', "Shared folders").open("fsmgmt.msc", ""),
        Row::new('\u{E72C}', "Forget known addresses")
            .group("Repair")
            .about("Clears the DNS cache")
            .button("Clear", || {
                sys::run("ipconfig.exe", &["/flushdns"])?;
                Ok(After::Tell("The DNS cache is empty now".into()))
            }),
        Row::new('\u{E777}', "Network reset")
            .about("Installs all adapters again. VPN programs may have to be set up anew")
            .admin()
            .confirm(
                "Reset",
                "Reset the network?",
                "All adapters are removed and installed again, and the computer restarts in a minute.",
                || {
                    admin::ask(&[
                        Task::run(&["netsh.exe", "winsock", "reset"]),
                        Task::run(&["netcfg.exe", "-d"]),
                        Task::run(&["shutdown.exe", "/r", "/t", "60"]),
                    ])?;
                    Ok(After::Tell("The computer restarts in a minute".into()))
                },
            ),
        Row::new('\u{E83D}', "Firewall").group("Related").go(Page::Security),
        Row::new('\u{E774}', "Internet options").open("inetcpl.cpl", ""),
    ]
}

pub fn usage_rows() -> Vec<Row> {
    let mut rows: Vec<Row> = cards()
        .into_iter()
        .filter_map(|card| {
            let (received, sent) = card.index.parse().ok().and_then(traffic)?;
            (received + sent > 0).then(|| {
                Row::new('\u{EC4A}', card.name)
                    .about(format!("{} received, {} sent", size_text(received), size_text(sent)))
                    .text(size_text(received + sent))
            })
        })
        .collect();
    if rows.is_empty() {
        rows.push(Row::new('\u{EC4A}', "Nothing yet"));
    }
    rows[0].group = Some("Since the computer started");
    rows.push(
        Row::new('\u{E9D9}', "By program")
            .group("More")
            .about("The Task Manager counts it: App history")
            .open(&rs_ui::shell::task_manager(), ""),
    );
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_addresses() {
        let ip = |text: &str| text.parse::<Ipv4Addr>().unwrap();
        assert_eq!(
            parse_address("192.168.1.50/24 192.168.1.1"),
            Some((ip("192.168.1.50"), ip("255.255.255.0"), Some(ip("192.168.1.1"))))
        );
        assert_eq!(parse_address("10.0.0.2/8"), Some((ip("10.0.0.2"), ip("255.0.0.0"), None)));
        assert_eq!(parse_address("10.0.0.2/32").unwrap().1, ip("255.255.255.255"));
        for bad in [
            "",
            "10.0.0.2",
            "10.0.0.2/0",
            "10.0.0.2/33",
            "x/24",
            "10.0.0.2/8 a",
            "1.1.1.1/8 1.1.1.2 z",
        ] {
            assert_eq!(parse_address(bad), None, "{bad}");
        }
    }

    /// Reads only.
    #[test]
    fn every_adapter_has_a_page() {
        // SAFETY: COM for this test thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        for card in cards() {
            let sheet = adapter(&card.id);
            assert_eq!(sheet.title.as_ref(), Some(&card.name));
            assert!(sheet.rows.len() >= 10, "{}", card.name);
            assert!(sheet.rows.iter().any(|row| row.group == Some("Properties")));
        }
    }

    /// Reads only.
    #[test]
    fn windows_tells_about_the_proxy() {
        assert!(proxy().is_ok());
    }
}
