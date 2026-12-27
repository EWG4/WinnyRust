//! The pages, each a list of rows. Everything here runs outside the UI thread, with COM.

mod access;
mod accounts;
mod apps;
mod devices;
mod display;
mod gaming;
mod input;
mod look;
mod network;
mod orbit;
mod personal;
mod power;
mod privacy;
mod sound;
mod storage;
mod system;
mod taskbar;
mod time;
mod update;

use anyhow::Result;
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

use crate::{
    admin::{self, Task},
    model::{PAGES, Page, Place, Row},
    sys,
};

pub use network::trust_network;
pub use storage::clean_as_admin;
pub use time::set_clock;

/// A page that is ready to be shown.
#[derive(Default)]
pub struct Sheet {
    pub rows: Vec<Row>,
    /// If the name of the page does not say enough.
    pub title: Option<String>,
}

impl From<Vec<Row>> for Sheet {
    fn from(rows: Vec<Row>) -> Self {
        Self { rows, title: None }
    }
}

pub fn build(place: &Place) -> Sheet {
    let item = place.item.as_str();
    match place.page {
        Page::System => system::rows().into(),
        Page::Desktop => update::desktop_rows().into(),
        Page::Files => update::file_rows().into(),
        Page::SolarSystem => orbit::rows().into(),
        Page::Display => display::rows().into(),
        Page::NightLight => display::night_rows().into(),
        Page::AdvancedDisplay => display::advanced_rows().into(),
        Page::Graphics => display::graphics_rows().into(),
        Page::GraphicsApp => display::graphics_app(item),
        Page::Sound => sound::rows().into(),
        Page::SoundDevices => sound::device_list().into(),
        Page::SoundDevice => sound::device(item),
        Page::Mixer => sound::mixer_rows().into(),
        Page::Notifications => system::notification_rows().into(),
        Page::NotifyApp => system::notify_app(item),
        Page::Focus => system::focus_rows().into(),
        Page::Power => power::rows().into(),
        Page::Storage => storage::rows().into(),
        Page::StorageSense => storage::sense_rows().into(),
        Page::Cleanup => storage::cleanup_rows().into(),
        Page::SaveLocations => storage::location_rows().into(),
        Page::Disks => storage::disk_rows().into(),
        Page::Multitasking => system::multitasking_rows().into(),
        Page::Activation => system::activation_rows().into(),
        Page::Troubleshoot => system::troubleshoot_rows().into(),
        Page::Recovery => system::recovery_rows().into(),
        Page::RemoteDesktop => system::remote_rows().into(),
        Page::Clipboard => system::clipboard_rows().into(),
        Page::Features => apps::feature_rows().into(),
        Page::Developers => system::developer_rows().into(),
        Page::About => system::about_rows().into(),
        Page::Devices => devices::rows().into(),
        Page::Bluetooth => devices::bluetooth_rows().into(),
        Page::Printers => devices::printer_rows().into(),
        Page::Printer => devices::printer(item),
        Page::Cameras => devices::camera_rows().into(),
        Page::Mouse => input::mouse_rows().into(),
        Page::Touchpad => input::touchpad_rows().into(),
        Page::Pen => input::pen_rows().into(),
        Page::Autoplay => devices::autoplay_rows().into(),
        Page::Usb => devices::usb_rows().into(),
        Page::Network => network::rows().into(),
        Page::Wifi => network::wifi_page().into(),
        Page::KnownWifi => network::known_rows().into(),
        Page::Ethernet => network::ethernet_rows().into(),
        Page::Adapter => network::adapter(item),
        Page::Vpn => network::vpn_rows().into(),
        Page::Hotspot => network::hotspot_rows().into(),
        Page::Proxy => network::proxy_rows().into(),
        Page::Dialup => network::dialup_rows().into(),
        Page::AdvancedNetwork => network::advanced_rows().into(),
        Page::DataUsage => network::usage_rows().into(),
        Page::Personalization => personal::rows().into(),
        Page::Background => personal::background_rows().into(),
        Page::Look => look::rows().into(),
        Page::Colors => personal::color_rows().into(),
        Page::Themes => personal::theme_rows().into(),
        Page::LockScreen => personal::lock_rows().into(),
        Page::Start => taskbar::start_rows().into(),
        Page::Taskbar => taskbar::rows().into(),
        Page::DesktopIcons => personal::icon_rows().into(),
        Page::Fonts => personal::font_rows().into(),
        Page::Apps => apps::rows().into(),
        Page::Installed => apps::installed_rows().into(),
        Page::InstalledApp => apps::app(item),
        Page::DefaultApps => apps::default_rows().into(),
        Page::Startup => apps::startup_rows().into(),
        Page::AdvancedApps => apps::advanced_rows().into(),
        Page::Aliases => apps::alias_rows().into(),
        Page::Video => apps::video_rows().into(),
        Page::Accounts => accounts::rows().into(),
        Page::YourInfo => accounts::info_rows().into(),
        Page::SignIn => accounts::sign_in_rows().into(),
        Page::Users => accounts::user_rows().into(),
        Page::Backup => accounts::backup_rows().into(),
        Page::Workplace => accounts::work_rows().into(),
        Page::Time => time::rows().into(),
        Page::DateTime => time::date_rows().into(),
        Page::Clocks => time::clock_rows().into(),
        Page::Language => time::language_rows().into(),
        Page::Formats => time::format_rows().into(),
        Page::Typing => input::typing_rows().into(),
        Page::Speech => time::speech_rows().into(),
        Page::Gaming => gaming::rows().into(),
        Page::GameBar => gaming::bar_rows().into(),
        Page::Captures => gaming::capture_rows().into(),
        Page::GameMode => gaming::mode_rows().into(),
        Page::Accessibility => access::rows().into(),
        Page::TextSize => access::text_rows().into(),
        Page::VisualEffects => access::effect_rows().into(),
        Page::PointerLook => access::pointer_rows().into(),
        Page::TextCursor => access::cursor_rows().into(),
        Page::Magnifier => access::magnifier_rows().into(),
        Page::ColorFilters => access::filter_rows().into(),
        Page::Contrast => access::contrast_rows().into(),
        Page::Narrator => access::narrator_rows().into(),
        Page::AudioHelp => access::audio_rows().into(),
        Page::Captions => access::caption_rows().into(),
        Page::SpeechHelp => access::speech_rows().into(),
        Page::KeyboardHelp => access::keyboard_rows().into(),
        Page::MouseKeys => access::mouse_rows().into(),
        Page::Privacy => privacy::rows().into(),
        Page::Security => privacy::security_rows().into(),
        Page::Encryption => privacy::encryption_rows().into(),
        Page::General => privacy::general_rows().into(),
        Page::SpeechPrivacy => privacy::speech_rows().into(),
        Page::Inking => privacy::inking_rows().into(),
        Page::Diagnostics => privacy::diagnostic_rows().into(),
        Page::Activity => privacy::activity_rows().into(),
        Page::SearchPrivacy => privacy::search_rows().into(),
        Page::Permission => privacy::permission(item),
        Page::Update => update::rows().into(),
        Page::WinnyRust => update::own_rows().into(),
        Page::UpdateHistory => update::history_rows().into(),
        Page::UpdateOptions => update::option_rows().into(),
        Page::OptionalUpdates => update::optional_rows().into(),
        Page::Delivery => update::delivery_rows().into(),
        Page::Insider => update::insider_rows().into(),
    }
}

/// A row for each page below this one, with a word about what is there.
fn children(page: Page, about: &[(Page, &str)]) -> Vec<Row> {
    PAGES
        .iter()
        .filter(|child| child.parent == Some(page) && !child.needs_item())
        .map(|child| {
            let text = about.iter().find(|(page, _)| *page == child.page).map_or("", |(_, t)| *t);
            Row::new(child.glyph, child.title).about(text).go(child.page)
        })
        .collect()
}

/// Whose setting it is.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Hive {
    User,
    /// Of the whole computer: only an administrator may change it.
    Machine,
}

impl Hive {
    fn root(self) -> HKEY {
        if self == Self::User { HKEY_CURRENT_USER } else { HKEY_LOCAL_MACHINE }
    }

    fn number(self, key: &str, name: &str) -> Option<u32> {
        sys::number(self.root(), key, name)
    }

    fn text(self, key: &str, name: &str) -> Option<String> {
        sys::text(self.root(), key, name)
    }

    fn set_number(self, key: &str, name: &str, value: u32) -> Result<()> {
        match self {
            Self::User => sys::set_number(HKEY_CURRENT_USER, key, name, value),
            Self::Machine => admin::ask(&[Task::number(key, name, value)]),
        }
    }

    fn set_text(self, key: &str, name: &str, value: &str) -> Result<()> {
        match self {
            Self::User => sys::set_text(HKEY_CURRENT_USER, key, name, value),
            Self::Machine => admin::ask(&[Task::text(key, name, value)]),
        }
    }
}

/// A number in the registry that stands for on or off.
struct Flag {
    hive: Hive,
    key: String,
    name: String,
    on: u32,
    off: u32,
    /// What it means if nobody has written it yet.
    default: bool,
}

impl Flag {
    fn user(key: &str, name: &str) -> Self {
        let (key, name) = (key.to_owned(), name.to_owned());
        Self { hive: Hive::User, key, name, on: 1, off: 0, default: false }
    }

    fn machine(key: &str, name: &str) -> Self {
        Self { hive: Hive::Machine, ..Self::user(key, name) }
    }

    /// On without a value.
    fn on_by_default(mut self) -> Self {
        self.default = true;
        self
    }

    fn values(mut self, on: u32, off: u32) -> Self {
        (self.on, self.off) = (on, off);
        self
    }

    fn is_on(&self) -> bool {
        self.hive.number(&self.key, &self.name).map_or(self.default, |value| {
            // Other values mean what the usual one would mean.
            if value == self.on {
                true
            } else if value == self.off {
                false
            } else {
                self.default
            }
        })
    }

    fn row(self, row: Row) -> Row {
        self.row_then(row, || Ok(()))
    }

    /// `then` lets Windows know about it.
    fn row_then(self, row: Row, then: impl Fn() -> Result<()> + Send + Sync + 'static) -> Row {
        let row = if self.hive == Hive::Machine { row.admin() } else { row };
        row.switch(self.is_on(), move |on| {
            let value = if on { self.on } else { self.off };
            self.hive.set_number(&self.key, &self.name, value)?;
            then()
        })
    }
}

/// A number in the registry with a name for each value.
fn number_choice(
    row: Row,
    hive: Hive,
    key: &'static str,
    name: &'static str,
    options: &[(u32, &str)],
    default: u32,
) -> Row {
    let now = hive.number(key, name).unwrap_or(default);
    let values: Vec<u32> = options.iter().map(|(value, _)| *value).collect();
    let titles = options.iter().map(|(_, title)| (*title).to_owned()).collect();
    let row = if hive == Hive::Machine { row.admin() } else { row };
    let at = values.iter().position(|value| *value == now);
    row.choice(titles, at, move |index| hive.set_number(key, name, values[index]))
}

/// Fixed names as a list of choices.
fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn size_text(bytes: u64) -> String {
    let gigabytes = bytes as f64 / f64::from(1u32 << 30);
    match gigabytes {
        1000.0.. => format!("{:.1} TB", gigabytes / 1024.0),
        10.0.. => format!("{gigabytes:.0} GB"),
        1.0.. => format!("{gigabytes:.1} GB"),
        _ if bytes >= 1 << 20 => format!("{:.0} MB", gigabytes * 1024.0),
        _ => format!("{} KB", bytes.div_ceil(1024)),
    }
}

/// The file name without folder and ending.
fn stem(path: &str) -> String {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path);
    file.rsplit_once('.').map_or(file, |(name, _)| name).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Control;

    /// Reads this computer and changes nothing.
    #[test]
    fn every_page_has_sensible_rows() {
        // SAFETY: COM for this test thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        let mut slow = Vec::new();
        for about in PAGES.iter().filter(|about| !about.needs_item()) {
            let started = std::time::Instant::now();
            let rows = build(&about.page.into()).rows;
            if started.elapsed().as_millis() > 700 {
                slow.push((about.title, started.elapsed()));
            }
            assert!(!rows.is_empty(), "{}", about.title);
            for row in rows {
                assert!(!row.title.trim().is_empty(), "{}", about.title);
                match &row.control {
                    Control::Choice(options, current) => {
                        assert!(!options.is_empty(), "{}", row.title);
                        let known = *current < options.len() || *current == usize::MAX;
                        assert!(known, "{}", row.title);
                    }
                    Control::Go(place) => {
                        let needs = place.page.about().needs_item();
                        assert_eq!(needs, !place.item.is_empty(), "{}", row.title);
                    }
                    _ => {}
                }
            }
        }
        println!("slow: {slow:?}");
    }
}
