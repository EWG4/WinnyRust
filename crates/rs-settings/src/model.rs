//! What a page consists of. Pages are put together on a thread of their own, and so is whatever
//! a row does, because Windows can take its time with both.

use std::sync::Arc;

use anyhow::Result;
use rs_ipc::config::Design;
use rs_ui::theme::Colors;

/// What the user did to a row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Change {
    Press,
    On(bool),
    Pick(usize),
    /// 0 to 1.
    Level(f32),
    /// `0xRRGGBB`, again and again while one looks for it.
    Color(u32),
    /// Back to the default.
    Clear,
}

pub type Act = Arc<dyn Fn(Change) -> Result<After> + Send + Sync>;
pub type Answer = Arc<dyn Fn(&str) -> Result<After> + Send + Sync>;

/// What comes after it.
pub enum After {
    /// Reads the page again.
    Reload,
    Stay,
    /// Opens another page.
    Go(Place),
    Tell(String),
    Confirm(Question),
    /// Asks for one line of text.
    Ask {
        title: String,
        hint: String,
        /// Shown as dots.
        secret: bool,
        answer: Answer,
    },
}

pub struct Question {
    pub title: String,
    pub text: String,
    pub yes: String,
    pub no: String,
    pub on_yes: Act,
    /// Also when nobody answers in time.
    pub on_no: Option<Act>,
    pub seconds: Option<u32>,
    pub danger: bool,
}

#[derive(Clone)]
pub enum Control {
    None,
    Text(String),
    Switch(bool),
    Choice(Vec<String>, usize),
    /// The level, and how to say it.
    Slider(f32, fn(f32) -> String),
    /// Opens a window of another program.
    Arrow,
    /// Leads to another page of ours.
    Go(Place),
    Button(String),
    /// How full something is.
    Meter(f32),
    /// Colors as `0xRRGGBB`, the first one is what Windows uses.
    Swatches(Vec<u32>, usize),
    Gallery(Vec<String>, Option<usize>),
    /// Small pictures of what our windows can look like.
    Looks(Vec<Look>, usize),
    /// A color and whether the user chose it. Opens the picker.
    Color(u32, bool),
}

#[derive(Clone)]
pub struct Look {
    pub title: &'static str,
    pub design: Design,
    pub colors: Colors,
}

#[derive(Clone)]
pub struct Row {
    /// The title above this row.
    pub group: Option<&'static str>,
    pub glyph: char,
    /// A file whose icon is shown instead of the symbol.
    pub icon: Option<String>,
    pub title: String,
    pub about: String,
    pub control: Control,
    pub act: Option<Act>,
    /// Windows will ask for permission.
    pub admin: bool,
}

impl Row {
    pub fn new(glyph: char, title: impl Into<String>) -> Self {
        Self {
            group: None,
            glyph,
            icon: None,
            title: title.into(),
            about: String::new(),
            control: Control::None,
            act: None,
            admin: false,
        }
    }

    pub fn group(mut self, title: &'static str) -> Self {
        self.group = Some(title);
        self
    }

    pub fn about(mut self, text: impl Into<String>) -> Self {
        self.about = text.into();
        self
    }

    pub fn icon(mut self, file: Option<String>) -> Self {
        self.icon = file;
        self
    }

    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.control = Control::Text(text.into());
        self
    }

    pub fn meter(mut self, level: f32) -> Self {
        self.control = Control::Meter(level.clamp(0.0, 1.0));
        self
    }

    pub fn act(
        mut self,
        control: Control,
        act: impl Fn(Change) -> Result<After> + Send + Sync + 'static,
    ) -> Self {
        self.control = control;
        self.act = Some(Arc::new(act));
        self
    }

    pub fn switch(
        self,
        on: bool,
        set: impl Fn(bool) -> Result<()> + Send + Sync + 'static,
    ) -> Self {
        self.act(Control::Switch(on), move |change| {
            let Change::On(on) = change else { return Ok(After::Stay) };
            set(on)?;
            Ok(After::Reload)
        })
    }

    /// Without a known choice in `current`, nothing is marked.
    pub fn choice(
        self,
        options: Vec<String>,
        current: Option<usize>,
        set: impl Fn(usize) -> Result<()> + Send + Sync + 'static,
    ) -> Self {
        self.act(Control::Choice(options, current.unwrap_or(usize::MAX)), move |change| {
            let Change::Pick(index) = change else { return Ok(After::Stay) };
            set(index)?;
            Ok(After::Reload)
        })
    }

    pub fn slider(
        self,
        level: f32,
        say: fn(f32) -> String,
        set: impl Fn(f32) -> Result<()> + Send + Sync + 'static,
    ) -> Self {
        self.act(Control::Slider(level.clamp(0.0, 1.0), say), move |change| {
            let Change::Level(level) = change else { return Ok(After::Stay) };
            set(level)?;
            Ok(After::Stay)
        })
    }

    pub fn button(
        self,
        label: &str,
        act: impl Fn() -> Result<After> + Send + Sync + 'static,
    ) -> Self {
        self.act(Control::Button(label.into()), move |_| act())
    }

    /// The same with a page of its own.
    pub fn go(self, page: Page) -> Self {
        self.go_to(page, "")
    }

    /// `item` tells what the page is about, such as the id of a device.
    pub fn go_to(mut self, page: Page, item: &str) -> Self {
        self.control = Control::Go(Place { page, item: item.to_owned() });
        self
    }

    pub fn admin(mut self) -> Self {
        self.admin = true;
        self
    }

    /// Asks for a line of text and does something with it.
    pub fn ask(
        self,
        label: &str,
        title: &str,
        hint: &str,
        answer: impl Fn(&str) -> Result<After> + Send + Sync + 'static,
    ) -> Self {
        let (title, hint) = (title.to_owned(), hint.to_owned());
        let answer: Answer = Arc::new(answer);
        self.button(label, move || {
            let answer = Arc::clone(&answer);
            Ok(After::Ask { title: title.clone(), hint: hint.clone(), secret: false, answer })
        })
    }

    /// Asks whether this is really meant.
    pub fn confirm(
        self,
        label: &str,
        title: &str,
        text: &str,
        act: impl Fn() -> Result<After> + Send + Sync + 'static,
    ) -> Self {
        let (label, title, text) = (label.to_owned(), title.to_owned(), text.to_owned());
        let act: Act = Arc::new(move |_| act());
        self.button(&label.clone(), move || {
            Ok(After::Confirm(Question {
                title: title.clone(),
                text: text.clone(),
                yes: label.clone(),
                no: "Cancel".into(),
                on_yes: Arc::clone(&act),
                on_no: None,
                seconds: None,
                danger: true,
            }))
        })
    }

    /// Opens a program or a control panel.
    pub fn open(self, program: &str, arguments: &str) -> Self {
        let (program, arguments) = (program.to_owned(), arguments.to_owned());
        self.act(Control::Arrow, move |_| {
            rs_ui::shell::launch_with(&program, &arguments)?;
            Ok(After::Stay)
        })
    }
}

pub fn percent(level: f32) -> String {
    format!("{}%", (level * 100.0).round())
}

/// A page, and what it is about if there are many of its kind.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Place {
    pub page: Page,
    pub item: String,
}

impl From<Page> for Place {
    fn from(page: Page) -> Self {
        Self { page, item: String::new() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Page {
    System,
    Display,
    NightLight,
    AdvancedDisplay,
    Graphics,
    GraphicsApp,
    Sound,
    SoundDevices,
    SoundDevice,
    Mixer,
    Notifications,
    NotifyApp,
    Focus,
    Power,
    Storage,
    StorageSense,
    Cleanup,
    SaveLocations,
    Disks,
    Multitasking,
    Activation,
    Troubleshoot,
    Recovery,
    RemoteDesktop,
    Clipboard,
    Features,
    Developers,
    About,
    Devices,
    Bluetooth,
    Printers,
    Printer,
    Cameras,
    Mouse,
    Touchpad,
    Pen,
    Autoplay,
    Usb,
    Network,
    Wifi,
    KnownWifi,
    Ethernet,
    Adapter,
    Vpn,
    Hotspot,
    Proxy,
    Dialup,
    AdvancedNetwork,
    DataUsage,
    Personalization,
    Background,
    Look,
    Colors,
    Themes,
    LockScreen,
    Start,
    Taskbar,
    DesktopIcons,
    Fonts,
    Apps,
    Installed,
    InstalledApp,
    DefaultApps,
    Startup,
    AdvancedApps,
    Aliases,
    Video,
    Accounts,
    YourInfo,
    SignIn,
    Users,
    Backup,
    Workplace,
    Time,
    DateTime,
    Clocks,
    Language,
    Formats,
    Typing,
    Speech,
    Gaming,
    GameBar,
    Captures,
    GameMode,
    Accessibility,
    TextSize,
    VisualEffects,
    PointerLook,
    TextCursor,
    Magnifier,
    ColorFilters,
    Contrast,
    Narrator,
    AudioHelp,
    Captions,
    SpeechHelp,
    KeyboardHelp,
    MouseKeys,
    Privacy,
    Security,
    Encryption,
    General,
    SpeechPrivacy,
    Inking,
    Diagnostics,
    Activity,
    SearchPrivacy,
    Permission,
    Update,
    UpdateHistory,
    UpdateOptions,
    OptionalUpdates,
    Delivery,
    Insider,
    /// This program itself.
    WinnyRust,
    Desktop,
    Files,
    SolarSystem,
}

pub struct About {
    pub page: Page,
    pub title: &'static str,
    pub glyph: char,
    pub parent: Option<Page>,
    /// Also found under these words. The names of Windows' own pages are among them. A star
    /// means that the page needs to know what it is about.
    pub words: &'static str,
}

impl About {
    pub fn needs_item(&self) -> bool {
        self.words == "*"
    }
}

const fn about(
    page: Page,
    title: &'static str,
    glyph: char,
    parent: Option<Page>,
    words: &'static str,
) -> About {
    About { page, title, glyph, parent, words }
}

#[rustfmt::skip]
pub const PAGES: [About; 118] = [
    about(Page::System, "System", '\u{E770}', None, "home"),
    about(Page::Display, "Display", '\u{E7F4}', Some(Page::System), "screen resolution scale monitor hdr brightness easeofaccess-display-brightness"),
    about(Page::NightLight, "Night light", '\u{F08C}', Some(Page::Display), "nightlight blue light warm"),
    about(Page::AdvancedDisplay, "Advanced display", '\u{E7F4}', Some(Page::Display), "display-advanced refresh rate hz bit depth"),
    about(Page::Graphics, "Graphics", '\u{F211}', Some(Page::Display), "display-advancedgraphics gpu preference game"),
    about(Page::GraphicsApp, "Graphics of an app", '\u{F211}', Some(Page::Graphics), "*"),
    about(Page::Sound, "Sound", '\u{E767}', Some(Page::System), "volume speakers microphone output input mute audio sound-defaultoutputproperties"),
    about(Page::SoundDevices, "All sound devices", '\u{E9E9}', Some(Page::Sound), "sound-devices disabled"),
    about(Page::SoundDevice, "Sound device", '\u{E767}', Some(Page::SoundDevices), "*"),
    about(Page::Mixer, "Volume mixer", '\u{E9E9}', Some(Page::Sound), "apps-volume app volume"),
    about(Page::Notifications, "Notifications", '\u{EA8F}', Some(Page::System), "toast banner do not disturb"),
    about(Page::NotifyApp, "Notifications of an app", '\u{EA8F}', Some(Page::Notifications), "*"),
    about(Page::Focus, "Focus", '\u{E823}', Some(Page::System), "quiethours timer session"),
    about(Page::Power, "Power & battery", '\u{E945}', Some(Page::System), "powersleep batterysaver energyrecommendations sleep hibernate plan lid button"),
    about(Page::Storage, "Storage", '\u{EDA2}', Some(Page::System), "storagesense disk space free"),
    about(Page::StorageSense, "Storage Sense", '\u{EDA2}', Some(Page::Storage), "storagepolicies clean automatically"),
    about(Page::Cleanup, "Temporary files", '\u{E74D}', Some(Page::Storage), "storagerecommendations temp clean recycle downloads"),
    about(Page::SaveLocations, "Where new content is saved", '\u{E8B7}', Some(Page::Storage), "savelocations documents folder location"),
    about(Page::Disks, "Disks & volumes", '\u{EDA2}', Some(Page::Storage), "disksandvolumes partition letter volume"),
    about(Page::Multitasking, "Multitasking", '\u{E7C4}', Some(Page::System), "snap windows alt tab shake desktops"),
    about(Page::Activation, "Activation", '\u{E930}', Some(Page::System), "product key license"),
    about(Page::Troubleshoot, "Troubleshoot", '\u{E90F}', Some(Page::System), "problem fix repair"),
    about(Page::Recovery, "Recovery", '\u{E777}', Some(Page::System), "reset restore point advanced startup"),
    about(Page::RemoteDesktop, "Remote Desktop", '\u{E8AF}', Some(Page::System), "project rdp remote"),
    about(Page::Clipboard, "Clipboard", '\u{E77F}', Some(Page::System), "copy paste history"),
    about(Page::Features, "Optional features", '\u{E74C}', Some(Page::System), "optionalfeatures windows features"),
    about(Page::Developers, "Advanced", '\u{EC7A}', Some(Page::System), "developers developer mode long paths sudo powershell terminal"),
    about(Page::About, "About", '\u{E946}', Some(Page::System), "device specifications name version edition rename"),
    about(Page::WinnyRust, "WinnyRust", '\u{E777}', None, "winnyrust rs-shell check for updates version github movement animation minimize flow shrink features auto startup start with windows autostart sign in own"),
    about(Page::Desktop, "Desktop", '\u{E7F4}', Some(Page::WinnyRust), "app folders shelf icons arrange wallpaper"),
    about(Page::Files, "Files", '\u{E8B7}', Some(Page::WinnyRust), "files file explorer hidden extensions folder sizes winrar 7-zip menu preview thumbnails hover info"),
    about(Page::SolarSystem, "Solar system", '\u{E708}', Some(Page::WinnyRust), "solar system orbit planets earth 3d space station screen saver idle"),
    about(Page::Devices, "Bluetooth & devices", '\u{E702}', None, "connecteddevices pair"),
    about(Page::Bluetooth, "Devices", '\u{E702}', Some(Page::Devices), "bluetooth headphones paired connected"),
    about(Page::Printers, "Printers & scanners", '\u{E749}', Some(Page::Devices), "printer scanner default print"),
    about(Page::Printer, "Printer", '\u{E749}', Some(Page::Printers), "*"),
    about(Page::Cameras, "Cameras", '\u{E722}', Some(Page::Devices), "camera webcam"),
    about(Page::Mouse, "Mouse", '\u{E962}', Some(Page::Devices), "mousetouchpad pointer speed wheel scroll double click"),
    about(Page::Touchpad, "Touchpad", '\u{EFA5}', Some(Page::Devices), "devices-touchpad gestures tap"),
    about(Page::Pen, "Pen & Windows Ink", '\u{EC87}', Some(Page::Devices), "pen handwriting"),
    about(Page::Autoplay, "AutoPlay", '\u{E768}', Some(Page::Devices), "autoplay removable drive memory card"),
    about(Page::Usb, "USB", '\u{E88E}', Some(Page::Devices), "usb battery saver"),
    about(Page::Network, "Network & internet", '\u{E774}', None, "network-status internet address"),
    about(Page::Wifi, "Wi-Fi", '\u{E701}', Some(Page::Network), "network-wifi wireless password"),
    about(Page::KnownWifi, "Known networks", '\u{E701}', Some(Page::Wifi), "network-wifisettings forget saved password"),
    about(Page::Ethernet, "Ethernet & adapters", '\u{E839}', Some(Page::Network), "network-ethernet dns ip static address dhcp metered"),
    about(Page::Adapter, "Adapter", '\u{E839}', Some(Page::Ethernet), "*"),
    about(Page::Vpn, "VPN", '\u{E705}', Some(Page::Network), "network-vpn"),
    about(Page::Hotspot, "Mobile hotspot", '\u{E88A}', Some(Page::Network), "network-mobilehotspot share"),
    about(Page::Proxy, "Proxy", '\u{E8F1}', Some(Page::Network), "network-proxy script server"),
    about(Page::Dialup, "Dial-up", '\u{E717}', Some(Page::Network), "network-dialup modem"),
    about(Page::AdvancedNetwork, "Advanced network settings", '\u{E968}', Some(Page::Network), "network-advancedsettings datausage reset sharing hardware"),
    about(Page::DataUsage, "Data usage", '\u{EC4A}', Some(Page::AdvancedNetwork), "data usage limit traffic"),
    about(Page::Personalization, "Personalization", '\u{E771}', None, "personalize"),
    about(Page::Background, "Background", '\u{E8B9}', Some(Page::Personalization), "personalization-background wallpaper picture slideshow"),
    about(Page::Look, "Design and colors", '\u{E771}', Some(Page::Personalization), "personalization-design soft liquid glass palette theme black gray silver customize picker background accent text transparency corners"),
    about(Page::Colors, "Colors", '\u{E790}', Some(Page::Personalization), "personalization-colors dark light mode accent transparency"),
    about(Page::Themes, "Themes", '\u{E771}', Some(Page::Personalization), "themes desktop icons cursor sounds"),
    about(Page::LockScreen, "Lock screen", '\u{E72E}', Some(Page::Personalization), "lockscreen screen saver timeout"),
    about(Page::Start, "Start", '\u{E8FC}', Some(Page::Personalization), "personalization-start pinned recent menu"),
    about(Page::Taskbar, "Taskbar", '\u{E90E}', Some(Page::Personalization), "taskbar clock seconds tray icons dock position search"),
    about(Page::DesktopIcons, "Desktop icons", '\u{E8B9}', Some(Page::Themes), "this pc recycle bin network control panel icon"),
    about(Page::Fonts, "Fonts", '\u{E8D2}', Some(Page::Personalization), "font install"),
    about(Page::Apps, "Apps", '\u{E74C}', None, "programs"),
    about(Page::Installed, "Installed apps", '\u{E74C}', Some(Page::Apps), "appsfeatures uninstall remove programs"),
    about(Page::InstalledApp, "App", '\u{ECAA}', Some(Page::Installed), "*"),
    about(Page::DefaultApps, "Default apps", '\u{E8E5}', Some(Page::Apps), "defaultapps browser open with file type"),
    about(Page::Startup, "Startup", '\u{E7B5}', Some(Page::Apps), "startupapps startup run sign in"),
    about(Page::AdvancedApps, "Advanced app settings", '\u{E713}', Some(Page::Apps), "advanced-apps sources archive aliases share"),
    about(Page::Aliases, "App execution aliases", '\u{E756}', Some(Page::AdvancedApps), "alias python"),
    about(Page::Video, "Video playback", '\u{E714}', Some(Page::Apps), "videoplayback hdr video"),
    about(Page::Accounts, "Accounts", '\u{E77B}', None, "account user"),
    about(Page::YourInfo, "Your info", '\u{E77B}', Some(Page::Accounts), "yourinfo picture name"),
    about(Page::SignIn, "Sign-in options", '\u{E8D7}', Some(Page::Accounts), "signinoptions password pin hello dynamic lock"),
    about(Page::Users, "Other users", '\u{E716}', Some(Page::Accounts), "otherusers family add account administrator"),
    about(Page::Backup, "Windows backup", '\u{E753}', Some(Page::Accounts), "backup sync onedrive"),
    about(Page::Workplace, "Access work or school", '\u{E821}', Some(Page::Accounts), "workplace domain"),
    about(Page::Time, "Time & language", '\u{E823}', None, "time"),
    about(Page::DateTime, "Date & time", '\u{E787}', Some(Page::Time), "dateandtime zone clock synchronize"),
    about(Page::Clocks, "Additional clocks", '\u{E823}', Some(Page::DateTime), "second clock zone"),
    about(Page::Language, "Language & region", '\u{F2B7}', Some(Page::Time), "regionlanguage regionformatting country format calendar keyboard layout"),
    about(Page::Formats, "Regional format", '\u{F2B7}', Some(Page::Language), "short date long time first day"),
    about(Page::Typing, "Typing", '\u{E765}', Some(Page::Time), "typing autocorrect suggestions repeat emoji"),
    about(Page::Speech, "Speech", '\u{E720}', Some(Page::Time), "speech voice text-to-speech"),
    about(Page::Gaming, "Gaming", '\u{E7FC}', None, "game xbox"),
    about(Page::GameBar, "Game Bar", '\u{E7FC}', Some(Page::Gaming), "gaming-gamebar controller"),
    about(Page::Captures, "Captures", '\u{E722}', Some(Page::Gaming), "gaming-gamedvr record screenshot"),
    about(Page::GameMode, "Game Mode", '\u{E7FC}', Some(Page::Gaming), "gaming-gamemode"),
    about(Page::Accessibility, "Accessibility", '\u{E776}', None, "easeofaccess"),
    about(Page::TextSize, "Text size", '\u{E8D2}', Some(Page::Accessibility), "easeofaccess-display bigger text"),
    about(Page::VisualEffects, "Visual effects", '\u{E81E}', Some(Page::Accessibility), "easeofaccess-visualeffects animation transparency scrollbars"),
    about(Page::PointerLook, "Mouse pointer and touch", '\u{E8B0}', Some(Page::Accessibility), "easeofaccess-mousepointer cursor size color"),
    about(Page::TextCursor, "Text cursor", '\u{E8AC}', Some(Page::Accessibility), "easeofaccess-cursor indicator thickness blink"),
    about(Page::Magnifier, "Magnifier", '\u{E71E}', Some(Page::Accessibility), "easeofaccess-magnifier zoom"),
    about(Page::ColorFilters, "Color filters", '\u{E790}', Some(Page::Accessibility), "easeofaccess-colorfilter grayscale inverted color blind"),
    about(Page::Contrast, "Contrast themes", '\u{E793}', Some(Page::Accessibility), "easeofaccess-highcontrast high contrast"),
    about(Page::Narrator, "Narrator", '\u{F0B2}', Some(Page::Accessibility), "easeofaccess-narrator reader"),
    about(Page::AudioHelp, "Audio", '\u{E767}', Some(Page::Accessibility), "easeofaccess-audio mono flash"),
    about(Page::Captions, "Captions", '\u{E7F0}', Some(Page::Accessibility), "easeofaccess-closedcaptioning subtitles"),
    about(Page::SpeechHelp, "Speech access", '\u{E720}', Some(Page::Accessibility), "easeofaccess-speechrecognition voice access dictation"),
    about(Page::KeyboardHelp, "Keyboard help", '\u{E765}', Some(Page::Accessibility), "easeofaccess-keyboard sticky filter toggle keys"),
    about(Page::MouseKeys, "Mouse keys", '\u{E962}', Some(Page::Accessibility), "easeofaccess-mouse numeric keypad pointer"),
    about(Page::Privacy, "Privacy & security", '\u{EA18}', None, "privacy"),
    about(Page::Security, "Windows Security", '\u{E83D}', Some(Page::Privacy), "windowsdefender antivirus firewall defender virus scan"),
    about(Page::Encryption, "Device encryption", '\u{E8D7}', Some(Page::Privacy), "deviceencryption bitlocker"),
    about(Page::General, "Recommendations & offers", '\u{E946}', Some(Page::Privacy), "privacy-general advertising id"),
    about(Page::SpeechPrivacy, "Speech", '\u{E720}', Some(Page::Privacy), "privacy-speech online recognition"),
    about(Page::Inking, "Inking & typing personalization", '\u{E765}', Some(Page::Privacy), "privacy-speechtyping dictionary"),
    about(Page::Diagnostics, "Diagnostics & feedback", '\u{E9D9}', Some(Page::Privacy), "privacy-feedback telemetry tailored"),
    about(Page::Activity, "Activity history", '\u{E81C}', Some(Page::Privacy), "privacy-activityhistory"),
    about(Page::SearchPrivacy, "Search", '\u{E721}', Some(Page::Privacy), "search-permissions cortana-windowssearch search-moredetails indexing safesearch history"),
    about(Page::Permission, "App permission", '\u{E8D7}', Some(Page::Privacy), "*"),
    about(Page::Update, "Windows Update", '\u{E895}', None, "windowsupdate"),
    about(Page::UpdateHistory, "Update history", '\u{E81C}', Some(Page::Update), "windowsupdate-history installed uninstall update"),
    about(Page::UpdateOptions, "Advanced options", '\u{E713}', Some(Page::Update), "windowsupdate-options pause active hours restart metered"),
    about(Page::OptionalUpdates, "Optional updates", '\u{E896}', Some(Page::Update), "windowsupdate-optionalupdates driver"),
    about(Page::Delivery, "Delivery Optimization", '\u{E839}', Some(Page::Update), "delivery-optimization bandwidth"),
    about(Page::Insider, "Windows Insider Program", '\u{F1AD}', Some(Page::Update), "windowsinsider preview"),
];

impl Page {
    pub fn about(self) -> &'static About {
        PAGES.iter().find(|about| about.page == self).unwrap_or(&PAGES[0])
    }

    /// Those in the list on the left.
    pub fn top() -> impl Iterator<Item = Self> {
        PAGES.iter().filter(|about| about.parent.is_none()).map(|about| about.page)
    }

    /// From the list on the left to this page.
    pub fn path(self) -> Vec<Self> {
        let mut path = vec![self];
        while let Some(parent) = path[0].about().parent {
            path.insert(0, parent);
        }
        path
    }

    /// The page for a name such as "display" or "ms-settings:display".
    pub fn named(text: &str) -> Option<Self> {
        let name = text.trim().to_lowercase();
        let name = name.strip_prefix("ms-settings:").unwrap_or(&name);
        let name = name.split(['?', '&']).next().unwrap_or_default();
        if name.is_empty() {
            return None;
        }
        let title = |about: &&About| format!("{:?}", about.page).to_lowercase() == name;
        let word = |about: &&About| about.words.split(' ').any(|word| word == name);
        // "privacy-something" belongs to "privacy".
        let start = name.split('-').next().unwrap_or_default();
        let near = |about: &&About| {
            let page = format!("{:?}", about.page).to_lowercase();
            page == start || about.words.split(' ').any(|word| word == start)
        };
        let all = || PAGES.iter().filter(|about| !about.needs_item());
        all()
            .find(title)
            .or_else(|| all().find(word))
            .or_else(|| all().find(near))
            .map(|about| about.page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_windows_lead_to_our_pages() {
        for (name, page) in [
            ("ms-settings:display", Page::Display),
            ("ms-settings:network-wifi", Page::Wifi),
            ("ms-settings:network-mobilehotspot", Page::Hotspot),
            ("ms-settings:personalization-background", Page::Background),
            ("ms-settings:appsfeatures", Page::Installed),
            ("ms-settings:windowsupdate?action", Page::Update),
            ("ms-settings:windowsupdate-something", Page::Update),
            ("ms-settings:winnyrust", Page::WinnyRust),
            ("ms-settings:privacy-contacts", Page::Privacy),
            ("ms-settings:apps-volume", Page::Mixer),
            ("sound", Page::Sound),
            ("network", Page::Network),
            ("bluetooth", Page::Bluetooth),
            ("taskbar", Page::Taskbar),
            ("ms-settings:about", Page::About),
        ] {
            assert_eq!(Page::named(name), Some(page), "{name}");
        }
        assert_eq!(Page::named("ms-settings:"), None);
        assert_eq!(Page::named("ms-settings:nonsense"), None);
    }

    #[test]
    fn every_page_leads_back_to_the_list() {
        for about in &PAGES {
            let path = about.page.path();
            assert!(path.len() <= 4 && path[0].about().parent.is_none(), "{}", about.title);
        }
        assert_eq!(Page::top().count(), 12);
    }
}
