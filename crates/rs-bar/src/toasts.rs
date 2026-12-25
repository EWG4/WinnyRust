//! Notifications of apps. Windows keeps them in a database of the user and leaves showing them
//! to explorer.exe, so without it the bar reads them there. It never writes to it.

use std::{
    collections::BTreeSet,
    ffi::c_void,
    path::PathBuf,
    sync::{Mutex, PoisonError},
};

use rs_ui::{
    host,
    image::{self, Icon},
};
use windows::{
    Data::Xml::Dom::{XmlDocument, XmlElement},
    UI::Notifications::ToastNotificationManager,
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::EventLog::{
            EVT_HANDLE, EVT_SUBSCRIBE_NOTIFY_ACTION, EvtClose, EvtSubscribe,
            EvtSubscribeActionDeliver, EvtSubscribeToFutureEvents,
        },
        UI::{
            Shell::{IShellItem, SIGDN_NORMALDISPLAY},
            WindowsAndMessaging::PostMessageW,
        },
    },
    core::{HSTRING, Interface, w},
};

use crate::{
    clock,
    notices::{Notice, Open, Ring},
};

// The few functions of the SQLite that comes with Windows.
#[link(name = "winsqlite3", kind = "raw-dylib")]
unsafe extern "system" {
    fn sqlite3_open_v2(file: *const u8, db: *mut *mut c_void, flags: i32, vfs: *const u8) -> i32;
    fn sqlite3_busy_timeout(db: *mut c_void, milliseconds: i32) -> i32;
    fn sqlite3_prepare_v2(
        db: *mut c_void,
        text: *const u8,
        length: i32,
        statement: *mut *mut c_void,
        tail: *mut *const u8,
    ) -> i32;
    fn sqlite3_bind_int64(statement: *mut c_void, index: i32, value: i64) -> i32;
    fn sqlite3_step(statement: *mut c_void) -> i32;
    fn sqlite3_column_int64(statement: *mut c_void, column: i32) -> i64;
    fn sqlite3_column_blob(statement: *mut c_void, column: i32) -> *const u8;
    fn sqlite3_column_bytes(statement: *mut c_void, column: i32) -> i32;
    fn sqlite3_finalize(statement: *mut c_void) -> i32;
    fn sqlite3_close(db: *mut c_void) -> i32;
}

const READ_ONLY: i32 = 1;
const DONE_OK: i32 = 0;
const ROW: i32 = 100;

/// Tells a window when an app has sent something, until it is dropped.
///
/// The file of the database says so only much later, but Windows also writes a line into a log
/// at once, and calls whoever wants to know.
pub struct Listener {
    subscription: EVT_HANDLE,
    target: *mut Target,
}

struct Target {
    window: isize,
    message: u32,
}

impl Listener {
    pub fn start(window: HWND, message: u32) -> windows::core::Result<Self> {
        let target = Box::into_raw(Box::new(Target { window: window.0 as isize, message }));
        // SAFETY: static strings. `target` stays allocated until the subscription has ended.
        let subscription = unsafe {
            EvtSubscribe(
                None,
                None,
                w!("Microsoft-Windows-PushNotification-Platform/Operational"),
                // "Toast is delivered"
                w!("*[System[EventID=3153]]"),
                None,
                Some(target.cast_const().cast()),
                Some(delivered),
                EvtSubscribeToFutureEvents.0,
            )
        };
        match subscription {
            Ok(subscription) => Ok(Self { subscription, target }),
            Err(error) => {
                // SAFETY: made above, and nobody has got it.
                drop(unsafe { Box::from_raw(target) });
                Err(error)
            }
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // SAFETY: EvtClose waits for a running callback, which never blocks. After that nothing
        // refers to `target`. If it fails, these few bytes are better lost than used again.
        unsafe {
            if EvtClose(self.subscription).is_ok() {
                drop(Box::from_raw(self.target));
            }
        }
    }
}

unsafe extern "system" fn delivered(
    action: EVT_SUBSCRIBE_NOTIFY_ACTION,
    context: *const c_void,
    _: EVT_HANDLE,
) -> u32 {
    if action == EvtSubscribeActionDeliver {
        // SAFETY: `context` is the `Target` from `start`, alive as long as the subscription.
        // Posting from another thread is allowed.
        unsafe {
            let target = &*context.cast::<Target>();
            let window = HWND(target.window as *mut c_void);
            let _ = PostMessageW(Some(window), target.message, WPARAM(0), LPARAM(0));
        }
    }
    0
}

fn folder() -> Option<PathBuf> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    Some(local.join(r"Microsoft\Windows\Notifications"))
}

struct Database(*mut c_void);

impl Drop for Database {
    fn drop(&mut self) {
        // SAFETY: opened by `open`, and every statement has been finished before.
        unsafe { sqlite3_close(self.0) };
    }
}

struct Statement<'a> {
    raw: *mut c_void,
    _db: &'a Database,
}

impl Drop for Statement<'_> {
    fn drop(&mut self) {
        // SAFETY: made by `prepare` and finished once, while the database is open.
        unsafe { sqlite3_finalize(self.raw) };
    }
}

impl Database {
    fn open() -> Option<Self> {
        let file = folder()?.join("wpndatabase.db");
        let name: Vec<u8> = file.to_str()?.bytes().chain([0]).collect();
        let mut db = std::ptr::null_mut();
        // SAFETY: the name ends with a zero and `db` is a valid out-pointer. The handle has to
        // be closed even after an error.
        unsafe {
            let result = sqlite3_open_v2(name.as_ptr(), &mut db, READ_ONLY, std::ptr::null());
            let database = (!db.is_null()).then_some(Self(db))?;
            sqlite3_busy_timeout(db, 500);
            (result == DONE_OK).then_some(database)
        }
    }

    fn prepare(&self, text: &str) -> Option<Statement<'_>> {
        let mut raw = std::ptr::null_mut();
        // SAFETY: the text comes with its length, and the out-pointers are valid.
        let result = unsafe {
            let length = text.len() as i32;
            sqlite3_prepare_v2(self.0, text.as_ptr(), length, &mut raw, std::ptr::null_mut())
        };
        (result == DONE_OK && !raw.is_null()).then_some(Statement { raw, _db: self })
    }
}

impl Statement<'_> {
    fn bind(&self, value: i64) {
        // SAFETY: the statement is alive. A wrong index is an error and nothing more.
        unsafe { sqlite3_bind_int64(self.raw, 1, value) };
    }

    fn next(&self) -> bool {
        // SAFETY: the statement is alive.
        unsafe { sqlite3_step(self.raw) == ROW }
    }

    fn number(&self, column: i32) -> i64 {
        // SAFETY: called after `next` said that there is a row.
        unsafe { sqlite3_column_int64(self.raw, column) }
    }

    fn text(&self, column: i32) -> String {
        // SAFETY: as above. The bytes stay valid until the next call and are copied.
        unsafe {
            let start = sqlite3_column_blob(self.raw, column);
            let length = sqlite3_column_bytes(self.raw, column);
            if start.is_null() || length <= 0 {
                return String::new();
            }
            let bytes = std::slice::from_raw_parts(start, length as usize);
            String::from_utf8_lossy(bytes).into_owned()
        }
    }
}

/// The number of the newest one that was read. Windows counts from the newest that is left, so
/// after [`forget`] the next one can have a lower number.
static LAST: Mutex<i64> = Mutex::new(0);

/// From now on, only new ones count.
pub fn skip_old() {
    *LAST.lock().unwrap_or_else(PoisonError::into_inner) = newest();
}

fn newest() -> i64 {
    let Some(db) = Database::open() else { return 0 };
    let Some(query) = db.prepare("SELECT max([Order]) FROM Notification") else { return 0 };
    if query.next() { query.number(0) } else { 0 }
}

/// Those that came since the last time, the oldest first. Needs COM.
pub fn news() -> Vec<Notice> {
    // One thread at a time, so that none is read twice.
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    // The log can be a moment ahead of the database.
    for _ in 0..4 {
        let (number, found) = read(*last);
        if number > *last {
            *last = if forget(&found) { newest() } else { number };
            return found;
        }
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
    // Something else may have removed some.
    *last = (*last).min(newest());
    Vec::new()
}

/// Windows keeps those that it has not shown, and does so later when a Store app is opened. We
/// show them already. Returns whether some are gone.
fn forget(notices: &[Notice]) -> bool {
    if notices.is_empty() || host::is_owner(host::PROGRAM) {
        return false;
    }
    let senders: BTreeSet<&str> = notices.iter().map(|notice| notice.sender.as_str()).collect();
    for sender in senders {
        let result = ToastNotificationManager::History()
            .and_then(|history| history.ClearWithId(&HSTRING::from(sender)));
        if let Err(error) = result {
            tracing::debug!(%error, sender, "Windows keeps these notifications");
        }
    }
    true
}

fn read(number: i64) -> (i64, Vec<Notice>) {
    // More at once are not news but history.
    const QUERY: &str = "SELECT n.[Order], h.PrimaryId, n.Payload FROM Notification n \
        JOIN NotificationHandler h ON n.HandlerId = h.RecordId \
        WHERE n.Type = 'toast' AND n.[Order] > ?1 ORDER BY n.[Order] LIMIT 20";
    let mut newest = number;
    let mut found = Vec::new();
    let Some(db) = Database::open() else { return (newest, found) };
    let Some(query) = db.prepare(QUERY) else { return (newest, found) };
    query.bind(number);
    while query.next() {
        newest = query.number(0);
        let (sender, payload) = (query.text(1), query.text(2));
        match parse(&payload) {
            Ok(Some(toast)) => found.push(notice(sender, toast)),
            // Silent ones have nothing to say.
            Ok(None) => {}
            Err(error) => tracing::debug!(%error, sender, "a notification cannot be read"),
        }
    }
    (newest, found)
}

#[derive(Debug, Default, PartialEq)]
struct Toast {
    title: String,
    text: String,
    /// A file next to the text.
    picture: Option<String>,
    /// An address to open. Otherwise the app itself.
    address: Option<String>,
    ring: Ring,
}

/// What a toast looks like is written as XML.
fn parse(payload: &str) -> windows::core::Result<Option<Toast>> {
    let document = XmlDocument::new()?;
    document.LoadXml(&HSTRING::from(payload.trim_start_matches('\u{feff}')))?;
    let elements = |name: &str| -> windows::core::Result<Vec<XmlElement>> {
        let list = document.GetElementsByTagName(&HSTRING::from(name))?;
        (0..list.Length()?).map(|index| list.Item(index)?.cast()).collect()
    };
    let attribute = |element: &XmlElement, name: &str| {
        let value = element.GetAttribute(&HSTRING::from(name)).unwrap_or_default();
        Some(value.to_string_lossy()).filter(|value| !value.is_empty())
    };
    let mut lines = Vec::new();
    for element in elements("text")? {
        let text = element.InnerText()?.to_string_lossy();
        // Who sent it comes last, in small print.
        if !text.trim().is_empty() && attribute(&element, "placement").is_none() {
            lines.push(text.trim().to_owned());
        }
    }
    if lines.is_empty() {
        return Ok(None);
    }
    let title = lines.remove(0);
    let picture = elements("image")?.iter().find_map(|image| {
        let place = attribute(image, "placement")?;
        place.eq_ignore_ascii_case("appLogoOverride").then_some(())?;
        let source = attribute(image, "src")?;
        let file = source.strip_prefix("file:///").unwrap_or(&source).replace('/', r"\");
        // Never from the internet.
        (file.get(1..3) == Some(r":\")).then_some(file)
    });
    let address = elements("toast")?.first().and_then(|toast| {
        let kind = attribute(toast, "activationType")?;
        kind.eq_ignore_ascii_case("protocol").then(|| attribute(toast, "launch")).flatten()
    });
    let scenario = elements("toast")?.first().and_then(|toast| attribute(toast, "scenario"));
    let audio = elements("audio")?;
    let audio = audio.first();
    let of_audio = |name: &str| audio.and_then(|audio| attribute(audio, name));
    let ring = ring(
        &scenario.unwrap_or_default(),
        &of_audio("src").unwrap_or_default(),
        of_audio("loop").is_some_and(|value| value.eq_ignore_ascii_case("true")),
        of_audio("silent").is_some_and(|value| value.eq_ignore_ascii_case("true")),
    );
    Ok(Some(Toast { title, text: lines.join("\n"), picture, address, ring }))
}

/// What a toast asks for. A file of its own is not played, but the usual sound instead.
fn ring(scenario: &str, source: &str, is_loop: bool, silent: bool) -> Ring {
    if silent {
        return Ring::Silent;
    }
    let event = source.strip_prefix("ms-winsoundevent:").filter(|event| {
        event.starts_with("Notification.")
            && event.chars().all(|sign| sign.is_ascii_alphanumeric() || sign == '.')
    });
    let scenario = scenario.to_lowercase();
    match (scenario.as_str(), event) {
        ("alarm", event) => Ring::Loop(event.unwrap_or("Notification.Looping.Alarm").into()),
        ("incomingcall", event) => Ring::Loop(event.unwrap_or("Notification.Looping.Call").into()),
        (_, Some(event)) if is_loop => Ring::Loop(event.into()),
        ("reminder", None) => Ring::Once("Notification.Reminder".into()),
        (_, Some(event)) => Ring::Once(event.into()),
        _ => Ring::default(),
    }
}

fn notice(sender: String, toast: Toast) -> Notice {
    let item = format!(r"shell:AppsFolder\{sender}");
    let own = toast.picture.and_then(|file| image::thumbnail(&file, 64).ok());
    let icon = own.or_else(|| image::from_shell_item(&item, 64).ok()).map(Icon::from);
    // Only addresses that lead to a page or to the app: a file could be a program.
    let address = toast.address.filter(|address| is_harmless(address));
    Notice {
        id: 0,
        app: name_of(&item).unwrap_or_else(|| short_name(&sender)),
        sender,
        icon,
        title: toast.title,
        text: toast.text,
        time: clock::now(false).time,
        open: Open::Launch(address.unwrap_or(item)),
        ring: toast.ring,
    }
}

/// `https:` or the name of an app, but no path and no file.
fn is_harmless(address: &str) -> bool {
    address.split_once(':').is_some_and(|(scheme, _)| {
        scheme.len() > 1
            && !["file", "shell", "search-ms", "ms-msdt"].contains(&scheme.to_lowercase().as_str())
            && scheme.chars().all(|sign| sign.is_ascii_alphanumeric() || "+-.".contains(sign))
    })
}

fn name_of(item: &str) -> Option<String> {
    let item: IShellItem = rs_ui::shell::item(item).ok()?;
    // SAFETY: the string is copied, then freed as documented.
    unsafe {
        let text = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
        let name = String::from_utf16_lossy(text.as_wide());
        windows::Win32::System::Com::CoTaskMemFree(Some(text.0.cast()));
        Some(name)
    }
}

fn short_name(sender: &str) -> String {
    let name = sender.rsplit('\\').next().unwrap_or(sender);
    name.split('!').next().unwrap_or(name).trim_end_matches(".exe").to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_of_toasts() {
        let once = |event: &str| Ring::Once(event.into());
        let repeated = |event: &str| Ring::Loop(event.into());
        assert_eq!(ring("", "", false, false), once("Notification.Default"));
        assert_eq!(
            ring("", "ms-winsoundevent:Notification.IM", false, false),
            once("Notification.IM")
        );
        assert_eq!(ring("alarm", "", false, false), repeated("Notification.Looping.Alarm"));
        let call = "ms-winsoundevent:Notification.Looping.Call3";
        assert_eq!(ring("incomingCall", call, true, false), repeated("Notification.Looping.Call3"));
        assert_eq!(ring("reminder", "", false, false), once("Notification.Reminder"));
        assert_eq!(ring("alarm", call, true, true), Ring::Silent);
        // Neither files nor other events.
        for odd in ["ms-appx:///a.wav", r"C:\a.wav", r"ms-winsoundevent:..\a", "ms-winsoundevent:X"]
        {
            assert_eq!(ring("", odd, false, false), Ring::default(), "{odd}");
        }
    }

    #[test]
    fn toasts_are_read() {
        let toast = parse(
            r#"<toast launch="https://example.com/a?b=1&amp;c=2" activationType="protocol">
            <visual><binding template="ToastGeneric"><text>Omar</text><text>مرحبا</text>
            <text>Second</text><text placement="attribution">via Web</text>
            <image placement="appLogoOverride" src="file:///C:/x/a.png"/>
            <image src="https://example.com/b.png"/></binding></visual></toast>"#,
        );
        let expected = Toast {
            title: "Omar".into(),
            text: "مرحبا\nSecond".into(),
            picture: Some(r"C:\x\a.png".into()),
            address: Some("https://example.com/a?b=1&c=2".into()),
            ring: Ring::default(),
        };
        assert_eq!(toast.unwrap(), Some(expected));
        assert_eq!(parse("<toast><visual/></toast>").unwrap(), None);
        assert!(parse("no xml").is_err());
    }

    #[test]
    fn only_harmless_addresses() {
        assert!(is_harmless("https://example.com") && is_harmless("ms-settings:display"));
        for bad in [r"C:\x.exe", "file:///C:/x.exe", "shell:startup", "calc.exe", "a b:c"] {
            assert!(!is_harmless(bad), "{bad}");
        }
        assert_eq!(short_name(r"{1AC1}\WindowsPowerShell\powershell.exe"), "powershell");
        assert_eq!(short_name("Microsoft.App_8wek!App"), "Microsoft.App_8wek");
    }

    /// Opens the database of this computer without reading what is in it.
    #[test]
    fn the_database_can_be_opened() {
        if folder().is_some_and(|folder| folder.join("wpndatabase.db").exists()) {
            assert!(newest() >= 0);
            assert!(read(i64::MAX).1.is_empty());
            assert!(Listener::start(HWND::default(), 0).is_ok());
        }
    }
}
