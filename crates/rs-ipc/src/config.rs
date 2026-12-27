//! `%LOCALAPPDATA%\rs-shell\config.toml`. A missing file means defaults.

use std::path::PathBuf;

use serde::Deserialize;
use thiserror::Error;

use crate::paths;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("could not read config.toml: {0}")]
    Io(#[from] std::io::Error),
    #[error("config.toml is invalid: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("config.toml is invalid: {0}")]
    Edit(#[from] toml_edit::TomlError),
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub log_level: LogLevel,
    pub ui: UiConfig,
    pub bar: BarConfig,
    pub launcher: LauncherConfig,
    pub files: FilesConfig,
    pub desktop: DesktopConfig,
    pub notifications: NotificationConfig,
    pub screen: ScreenConfig,
    pub updates: UpdateConfig,
    pub orbit: OrbitConfig,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StartView {
    #[default]
    System,
    /// Low above the Earth.
    Earth,
}

/// The page with the solar system, for a computer that rests.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OrbitConfig {
    /// Without it there is no shortcut, no menu entry, and it never opens by itself.
    pub enabled: bool,
    /// What it shows first.
    pub start: StartView,
    /// Win+Shift+E, and an entry in the menu of the desktop.
    pub shortcut: bool,
    /// Opens after so many minutes without mouse and keyboard. 0: never.
    pub after_minutes: u32,
    /// Whoever leaves it has to sign in again.
    pub lock: bool,
    /// The weather from open-meteo.com, which gets a rough place, and the orbit of the space
    /// station from celestrak.org and the clouds of the Earth from NASA, which get nothing.
    pub online: bool,
    /// Where the user is. Without it a city in the time zone.
    pub city: String,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
}

impl Default for OrbitConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            start: StartView::System,
            shortcut: true,
            after_minutes: 0,
            lock: false,
            online: false,
            city: String::new(),
            latitude: None,
            longitude: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpdateConfig {
    /// New versions of rs-shell are fetched from GitHub and used after the next start.
    pub automatic: bool,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self { automatic: true }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiConfig {
    /// The shape of everything: calm surfaces, or liquid glass.
    pub design: Design,
    /// The colors that are not chosen one by one.
    pub palette: Palette,
    /// `"#RRGGBB"`. By default that of the palette, or the accent color chosen in Windows.
    pub accent: Option<Color>,
    /// Behind everything in a window.
    pub background: Option<Color>,
    /// Cards and buttons.
    pub surface: Option<Color>,
    /// Text boxes, and the pages that lists lie on.
    pub field: Option<Color>,
    /// Menus, dialogs, Start and the cards of the taskbar.
    pub popup: Option<Color>,
    pub bar: Option<Color>,
    pub text: Option<Color>,
    /// Lies thinly over what is selected or under the pointer.
    pub highlight: Option<Color>,
    pub border: Option<Color>,
    pub danger: Option<Color>,
    pub attention: Option<Color>,
    pub good: Option<Color>,
    /// Percent, 30 to 100. Below 100 the wallpaper shines through.
    pub opacity: Option<u32>,
    /// Percent, 0 to 200.
    pub roundness: Option<u32>,
    /// How windows are minimized, and app folders open.
    pub movement: Movement,
}

impl UiConfig {
    /// Only the lines of `[ui]`.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        Ok(toml::from_str(text)?)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Design {
    #[default]
    Soft,
    Glass,
}

impl Design {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Soft => "soft",
            Self::Glass => "glass",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Movement {
    /// Pours into the button or the icon.
    #[default]
    Flow,
    /// Becomes smaller and fades on the way there, as in Windows.
    Shrink,
    Off,
}

impl Movement {
    /// With how it is written in the file, and how people read it.
    pub const ALL: [(Self, &'static str, &'static str); 3] = [
        (Self::Flow, "flow", "Flow"),
        (Self::Shrink, "shrink", "Shrink"),
        (Self::Off, "off", "Off"),
    ];
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Palette {
    /// Gray on black.
    #[default]
    Graphite,
    /// Black on gray.
    Steel,
    /// Black text on light gray.
    Silver,
    Dark,
    Light,
    /// Dark or light, as chosen in Windows.
    Windows,
    Midnight,
    Forest,
    Plum,
    Sand,
    /// Only the wallpaper gives it color.
    Clear,
}

impl Palette {
    pub const ALL: [Self; 11] = [
        Self::Graphite,
        Self::Steel,
        Self::Silver,
        Self::Dark,
        Self::Light,
        Self::Windows,
        Self::Midnight,
        Self::Forest,
        Self::Plum,
        Self::Sand,
        Self::Clear,
    ];

    /// As it is written in the file.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Graphite => "graphite",
            Self::Steel => "steel",
            Self::Silver => "silver",
            Self::Dark => "dark",
            Self::Light => "light",
            Self::Windows => "windows",
            Self::Midnight => "midnight",
            Self::Forest => "forest",
            Self::Plum => "plum",
            Self::Sand => "sand",
            Self::Clear => "clear",
        }
    }

    /// As people read it.
    pub fn title(self) -> &'static str {
        match self {
            Self::Graphite => "Gray on black",
            Self::Steel => "Black on gray",
            Self::Silver => "Silver",
            Self::Dark => "Dark",
            Self::Light => "Light",
            Self::Windows => "Like Windows",
            Self::Midnight => "Midnight",
            Self::Forest => "Forest",
            Self::Plum => "Plum",
            Self::Sand => "Sand",
            Self::Clear => "Clear",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LauncherConfig {
    /// Shortcuts, programs or `shell:AppsFolder` items. Chosen automatically if missing.
    pub pinned: Option<Vec<String>>,
    /// Files that were opened lately.
    pub show_recent: bool,
    /// Next to the power buttons: `documents`, `downloads`, `music`, `pictures`, `videos`,
    /// `home`, `settings`, `files`.
    pub folders: Vec<String>,
    /// Instead of the first letter of the name.
    pub picture: Option<PathBuf>,
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self { pinned: None, show_recent: true, folders: Vec::new(), picture: None }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FilesConfig {
    pub show_hidden: bool,
    pub show_extensions: bool,
    /// Pictures instead of icons where there is a preview.
    pub thumbnails: bool,
    /// A card with size, date and more when the pointer rests on a file.
    pub hover_info: bool,
    /// Adds up the folders on the screen, slowly and in the background.
    pub folder_sizes: bool,
    /// WinRAR, 7-Zip and others in the menu of files.
    pub other_programs: bool,
    /// The File Explorer button on the taskbar opens rs-files.
    pub replace_explorer: bool,
}

impl Default for FilesConfig {
    fn default() -> Self {
        Self {
            show_hidden: false,
            show_extensions: true,
            thumbnails: true,
            hover_info: true,
            folder_sizes: true,
            other_programs: true,
            replace_explorer: true,
        }
    }
}

/// Used only while rs-shell is the shell. By default the wallpaper chosen in Windows.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DesktopConfig {
    pub wallpaper: Option<PathBuf>,
    /// Behind or instead of the wallpaper, as `"#RRGGBB"`.
    pub color: Option<Color>,
    /// Shows the pictures of this folder one after the other.
    pub slideshow: Option<PathBuf>,
    pub slideshow_minutes: u32,
    pub slideshow_shuffle: bool,
    /// One icon dropped onto another puts both into a folder, as on a phone.
    pub app_folders: bool,
    /// A place for files at the edge of the screen, while something is dragged.
    pub shelf: bool,
}

impl Default for DesktopConfig {
    fn default() -> Self {
        Self {
            wallpaper: None,
            color: None,
            slideshow: None,
            slideshow_minutes: 30,
            slideshow_shuffle: false,
            app_folders: true,
            shelf: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NotificationConfig {
    /// Nothing pops up. The list still fills.
    pub do_not_disturb: bool,
    /// As `"22:00"`: quiet from here to there, every day.
    pub quiet_from: Option<Clock>,
    pub quiet_to: Option<Clock>,
    /// Quiet while a game or a film fills the screen.
    pub quiet_fullscreen: bool,
    /// How long one stays on the screen.
    pub seconds: u32,
}

impl Default for NotificationConfig {
    fn default() -> Self {
        Self {
            do_not_disturb: false,
            quiet_from: None,
            quiet_to: None,
            quiet_fullscreen: true,
            seconds: 5,
        }
    }
}

/// Colors of the whole screen.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScreenConfig {
    /// Less blue light.
    pub night_light: bool,
    /// 0 to 100.
    pub night_strength: u32,
    /// Only between these two, if both are there.
    pub night_from: Option<Clock>,
    pub night_to: Option<Clock>,
    pub filter: ColorFilter,
    /// Over everything, with this strength from 0 to 100.
    pub tint: Option<Color>,
    pub tint_strength: u32,
}

impl Default for ScreenConfig {
    fn default() -> Self {
        Self {
            night_light: false,
            night_strength: 50,
            night_from: None,
            night_to: None,
            filter: ColorFilter::None,
            tint: None,
            tint_strength: 20,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorFilter {
    #[default]
    None,
    Grayscale,
    Inverted,
    /// Grayscale and inverted.
    Negative,
    Deuteranopia,
    Protanopia,
    Tritanopia,
}

impl ColorFilter {
    pub const ALL: [(Self, &'static str, &'static str); 7] = [
        (Self::None, "none", "None"),
        (Self::Grayscale, "grayscale", "Grayscale"),
        (Self::Inverted, "inverted", "Inverted"),
        (Self::Negative, "negative", "Grayscale inverted"),
        (Self::Deuteranopia, "deuteranopia", "Red-green (green weak)"),
        (Self::Protanopia, "protanopia", "Red-green (red weak)"),
        (Self::Tritanopia, "tritanopia", "Blue-yellow"),
    ];
}

/// Minutes since midnight, written as `"22:00"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct Clock(pub u32);

impl TryFrom<String> for Clock {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        text.split_once(':')
            .and_then(|(hour, minute)| Some((hour.parse().ok()?, minute.parse().ok()?)))
            .filter(|(hour, minute): &(u32, u32)| *hour < 24 && *minute < 60)
            .map(|(hour, minute)| Self(hour * 60 + minute))
            .ok_or_else(|| format!("{text:?} is not a time like \"22:00\""))
    }
}

impl std::fmt::Display for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:02}:{:02}", self.0 / 60, self.0 % 60)
    }
}

/// Whether `now` is between two times, also across midnight.
pub fn is_between(now: u32, from: Clock, to: Clock) -> bool {
    if from.0 <= to.0 { (from.0..to.0).contains(&now) } else { now >= from.0 || now < to.0 }
}

/// `0xRRGGBB`, written as `"#RRGGBB"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct Color(pub u32);

impl TryFrom<String> for Color {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        text.strip_prefix('#')
            .filter(|digits| digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|digits| u32::from_str_radix(digits, 16).ok())
            .map(Self)
            .ok_or_else(|| format!("{text:?} is not a color like \"#1C2B3A\""))
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BarConfig {
    pub edge: Edge,
    pub style: BarStyle,
    /// Take the place of the Windows taskbar while the bar runs beside explorer.exe.
    pub replace_windows_taskbar: bool,
    /// Height at 100% scaling. Clamped to 24..=96.
    pub height: u32,
    /// One bar per monitor, or only on the primary one.
    pub all_monitors: bool,
    /// With seconds the bar repaints once a second, without them once a minute.
    pub show_seconds: bool,
    /// Slides away while nobody needs it.
    pub autohide: bool,
    /// The magnifier next to Start.
    pub show_search: bool,
    /// Opens the board with weather, tasks and news.
    pub show_widgets: bool,
    /// A button, Win+Y and a menu for what is open and where.
    pub spaces: bool,
    /// The bell next to the clock.
    pub show_bell: bool,
    /// Programs that want attention light up.
    pub show_flashing: bool,
    /// Where the volume shows while its keys are pressed.
    pub indicator: Indicator,
    /// Processor and memory use, measured every two seconds.
    pub telemetry: bool,
    /// Programs whose tray icons are on the bar, such as `discord.exe`. The others are behind
    /// the arrow.
    pub tray_shown: Vec<String>,
    /// From before there was a list. Not used, but old files may still have it.
    pub tray_icons: Option<usize>,
    /// Programs or shortcuts. Taken from the Windows taskbar if missing.
    pub pinned: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BarStyle {
    /// From one side of the screen to the other, like Windows 11.
    Full,
    /// Islands of glass over the wallpaper.
    #[default]
    Floating,
}

impl BarStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Floating => "floating",
        }
    }
}

impl Default for BarConfig {
    fn default() -> Self {
        Self {
            edge: Edge::Bottom,
            style: BarStyle::Floating,
            replace_windows_taskbar: true,
            height: 48,
            all_monitors: true,
            show_seconds: false,
            autohide: false,
            show_search: true,
            show_widgets: false,
            spaces: true,
            show_bell: true,
            show_flashing: true,
            indicator: Indicator::Bar,
            telemetry: false,
            tray_shown: Vec::new(),
            tray_icons: None,
            pinned: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Indicator {
    /// Next to the bar.
    #[default]
    Bar,
    /// In the middle at the top of the screen.
    Top,
    /// At the top left.
    Corner,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    Top,
    #[default]
    Bottom,
    Left,
    Right,
}

impl Edge {
    pub const ALL: [Self; 4] = [Self::Bottom, Self::Top, Self::Left, Self::Right];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Bottom => "bottom",
            Self::Left => "left",
            Self::Right => "right",
        }
    }

    /// Along a side of the screen, from top to bottom.
    pub fn is_vertical(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
}

impl From<LogLevel> for tracing::Level {
    fn from(level: LogLevel) -> Self {
        match level {
            LogLevel::Error => Self::ERROR,
            LogLevel::Warn => Self::WARN,
            LogLevel::Info => Self::INFO,
            LogLevel::Debug => Self::DEBUG,
        }
    }
}

impl Config {
    pub fn load() -> Result<Self, ConfigError> {
        match std::fs::read_to_string(paths::config_file()?) {
            Ok(text) => Self::parse(&text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    fn parse(text: &str) -> Result<Self, ConfigError> {
        let mut config: Self = toml::from_str(text)?;
        config.bar.height = config.bar.height.clamp(24, 96);
        Ok(config)
    }

    /// The file, created from a commented template if there is none.
    pub fn ensure_file() -> Result<PathBuf, ConfigError> {
        let file = paths::config_file()?;
        if !file.exists() {
            write_file(&file, TEMPLATE)?;
        }
        Ok(file)
    }
}

/// What a setting can be.
pub use toml_edit::Value;

/// Every setting with its default, commented out.
pub const TEMPLATE: &str = include_str!("../config.template.toml");

/// Changes one setting and keeps everything else in the file, including comments.
pub fn set(
    section: &str,
    key: &str,
    value: impl Into<toml_edit::Value>,
) -> Result<(), ConfigError> {
    let file = Config::ensure_file()?;
    let text = std::fs::read_to_string(&file)?;
    write_file(&file, &with_value(&text, section, key, value.into())?)?;
    Ok(())
}

/// Goes back to the default of one setting.
pub fn remove(section: &str, key: &str) -> Result<(), ConfigError> {
    let file = Config::ensure_file()?;
    let mut document: toml_edit::DocumentMut = std::fs::read_to_string(&file)?.parse()?;
    if let Some(table) = document.get_mut(section).and_then(toml_edit::Item::as_table_mut) {
        table.remove(key);
    }
    write_file(&file, &document.to_string())?;
    Ok(())
}

fn with_value(
    text: &str,
    section: &str,
    key: &str,
    value: toml_edit::Value,
) -> Result<String, ConfigError> {
    let mut document: toml_edit::DocumentMut = text.parse()?;
    document[section].or_insert(toml_edit::table())[key] = toml_edit::value(value);
    Ok(document.to_string())
}

/// A list of paths, one per line.
pub fn list(items: impl IntoIterator<Item = String>) -> toml_edit::Value {
    let mut array: toml_edit::Array = items.into_iter().collect();
    for item in array.iter_mut() {
        item.decor_mut().set_prefix("\n    ");
    }
    array.set_trailing("\n");
    array.set_trailing_comma(true);
    toml_edit::Value::Array(array)
}

fn write_file(file: &std::path::Path, text: &str) -> std::io::Result<()> {
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    // Renamed into place, so that a reader never sees half a file.
    let temporary = file.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&temporary, text)?;
    std::fs::rename(&temporary, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_file_keeps_defaults() {
        let config = Config::parse("[bar]\nedge = \"top\"\n").unwrap();
        assert_eq!(config.bar.edge, Edge::Top);
        assert_eq!(config.bar.height, BarConfig::default().height);
    }

    #[test]
    fn the_template_is_the_default() {
        assert_eq!(Config::parse(TEMPLATE).unwrap(), Config::default());
        // Uncommented, every line must be a known setting.
        let active: String = TEMPLATE
            .lines()
            .map(|line| line.strip_prefix("#: ").unwrap_or(line))
            .flat_map(|line| [line, "\n"])
            .collect();
        Config::parse(&active).unwrap();
    }

    #[test]
    fn changing_a_setting_keeps_the_rest() {
        let text = "# mine\n[bar]\nheight = 40 # tall\n";
        let pins = list([r"C:\a b\x.lnk".to_owned(), "أداة".to_owned()]);
        let text = with_value(text, "bar", "pinned", pins).unwrap();
        let text = with_value(&text, "launcher", "pinned", list([])).unwrap();
        assert!(text.contains("# mine") && text.contains("# tall"));
        let config = Config::parse(&text).unwrap();
        assert_eq!(config.bar.height, 40);
        assert_eq!(config.bar.pinned.unwrap(), [r"C:\a b\x.lnk", "أداة"]);
        assert_eq!(config.launcher.pinned.unwrap(), Vec::<String>::new());
    }

    #[test]
    fn times() {
        let clock = |text: &str| Clock::try_from(text.to_owned());
        assert_eq!(clock("22:05"), Ok(Clock(22 * 60 + 5)));
        assert_eq!(clock("07:00").unwrap().to_string(), "07:00");
        assert!(clock("24:00").is_err() && clock("7").is_err() && clock("a:b").is_err());
        let night = |now| is_between(now, Clock(1320), Clock(420));
        assert!(night(1400) && night(10) && !night(420) && !night(800));
        assert!(
            is_between(500, Clock(480), Clock(540)) && !is_between(540, Clock(480), Clock(540))
        );
    }

    #[test]
    fn colors() {
        let color = |text: &str| {
            Config::parse(&format!("[desktop]\ncolor = \"{text}\"\n")).map(|c| c.desktop.color)
        };
        assert_eq!(color("#1c2B3a").unwrap(), Some(Color(0x1c2b3a)));
        assert!(color("red").is_err() && color("#12345").is_err() && color("#+12345").is_err());
    }

    #[test]
    fn typos_are_errors_and_height_is_clamped() {
        assert!(Config::parse("[bar]\nheigth = 40\n").is_err());
        assert_eq!(Config::parse("[bar]\nheight = 5000\n").unwrap().bar.height, 96);
    }
}
