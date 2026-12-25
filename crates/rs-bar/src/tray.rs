//! Notification area ("tray") icons.
//!
//! `Shell_NotifyIcon` looks for a window of class `Shell_TrayWnd` and sends it `WM_COPYDATA`. We
//! create one above explorer's, record the icon, and pass the message on. explorer therefore
//! always knows every icon too, so nothing is lost when this process ends, however it ends.

use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    rc::Rc,
};

use rs_ipc::taskbar::explorer_tray;
use rs_ui::{
    image::{self, Icon},
    window::{Window, WindowHandler, WindowOptions},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        System::DataExchange::COPYDATASTRUCT,
        UI::{
            Shell::{
                NIF_GUID, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_STATE, NIF_TIP, NIIF_NOSOUND,
                NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_BALLOONSHOW,
                NIN_BALLOONTIMEOUT, NIN_BALLOONUSERCLICK, NIN_SELECT, NIS_HIDDEN,
            },
            WindowsAndMessaging::{
                AllowSetForegroundWindow, ChangeWindowMessageFilterEx, FindWindowW, GetCursorPos,
                HICON, HWND_BROADCAST, HWND_TOPMOST, IsWindow, MSGFLT_ALLOW, PostMessageW,
                RegisterWindowMessageW, SET_WINDOW_POS_FLAGS, SMTO_ABORTIFHUNG, SWP_NOACTIVATE,
                SWP_NOMOVE, SWP_NOSIZE, SendMessageTimeoutW, SendNotifyMessageW,
                SetForegroundWindow, SetPropW, SetWindowPos, WM_CONTEXTMENU, WM_COPYDATA,
                WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_RBUTTONDOWN, WM_RBUTTONUP,
                WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{PCWSTR, w},
};

use crate::{
    icons::process_path,
    marks::{self, Mark, Marks},
    windows_list::process_id,
};

const FORWARD_TIMEOUT_MS: u32 = 500;
const KEEP_PLACE: SET_WINDOW_POS_FLAGS =
    SET_WINDOW_POS_FLAGS(SWP_NOMOVE.0 | SWP_NOSIZE.0 | SWP_NOACTIVATE.0);

/// How an app names its icon: by GUID, or by window and number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IconId {
    window: u32,
    number: u32,
    guid: u128,
}

impl IconId {
    fn matches(&self, other: &Self) -> bool {
        if self.guid != 0 || other.guid != 0 {
            self.guid == other.guid
        } else {
            self.window == other.window && self.number == other.number
        }
    }
}

/// The parts of `NOTIFYICONDATAW` we use. Handles are 32 bits wide in the message, whatever the
/// sender's architecture.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Notification {
    action: u32,
    id: IconId,
    flags: u32,
    callback: u32,
    icon: u32,
    tip: String,
    hidden: Option<bool>,
    version: u32,
    /// A message to pop up: title, text and flags. Empty takes it back.
    balloon: Option<(String, String, u32)>,
}

/// Little-endian reads from data another process sent, so nothing about it is trusted.
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn u32(&self, offset: usize) -> Option<u32> {
        let bytes = self.0.get(offset..offset + 4)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    }

    fn u128(&self, offset: usize) -> Option<u128> {
        let bytes = self.0.get(offset..offset + 16)?;
        Some(u128::from_le_bytes(bytes.try_into().ok()?))
    }

    fn text(&self, offset: usize, units: usize) -> Option<String> {
        let bytes = self.0.get(offset..offset + units * 2)?;
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .take_while(|&unit| unit != 0)
            .collect();
        Some(String::from_utf16_lossy(&units))
    }
}

impl Notification {
    /// `SHELLTRAYDATA`: a signature, the action, then `NOTIFYICONDATAW`.
    fn parse(data: &[u8]) -> Option<Self> {
        const BASE: usize = 8;
        let reader = Reader(data);
        let flags = reader.u32(BASE + 12)?;
        let has = |flag: u32| flags & flag != 0;
        // Fields from here on are missing in the structures of very old programs.
        let state = reader.u32(BASE + 280).unwrap_or(0);
        let mask = reader.u32(BASE + 284).unwrap_or(0);
        let guid = if has(NIF_GUID.0) { reader.u128(BASE + 936)? } else { 0 };
        Some(Self {
            action: reader.u32(4)?,
            id: IconId { window: reader.u32(BASE + 4)?, number: reader.u32(BASE + 8)?, guid },
            flags,
            callback: reader.u32(BASE + 16)?,
            icon: reader.u32(BASE + 20)?,
            tip: if has(NIF_TIP.0) { reader.text(BASE + 24, 128)? } else { String::new() },
            hidden: (has(NIF_STATE.0) && mask & NIS_HIDDEN.0 != 0)
                .then_some(state & NIS_HIDDEN.0 != 0),
            version: reader.u32(BASE + 800).unwrap_or(0),
            balloon: has(NIF_INFO.0)
                .then(|| {
                    let text = reader.text(BASE + 288, 256)?;
                    Some((reader.text(BASE + 804, 64)?, text, reader.u32(BASE + 932)?))
                })
                .flatten(),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrayIcon {
    pub id: IconId,
    pub icon: Option<Icon>,
    pub tip: String,
    /// The file name of the program it belongs to, in lower case.
    pub program: String,
    callback: u32,
    version: u32,
    hidden: bool,
}

/// A message a program wants to show at its icon.
#[derive(Debug, Clone, PartialEq)]
pub struct Balloon {
    pub id: IconId,
    /// The whole path.
    pub program: String,
    pub icon: Option<Icon>,
    pub title: String,
    pub text: String,
    pub silent: bool,
}

/// What a program hears about its message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heard {
    Shown,
    Clicked,
    Gone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Click {
    Left,
    Double,
    Right,
}

struct State {
    icons: RefCell<Vec<TrayIcon>>,
    balloons: RefCell<Vec<Balloon>>,
    /// What programs put on their buttons.
    marks: RefCell<Marks>,
    /// Told when the icons change.
    target: HWND,
    message: u32,
    /// Where a caller of `Shell_NotifyIconGetRect` is told its icon is: the bar.
    area: Cell<RECT>,
}

pub struct Tray {
    window: Window,
    state: Rc<State>,
}

thread_local! {
    static OUR_TRAY: Cell<isize> = const { Cell::new(0) };
}

/// Runs `call` while explorer's tray window is the one that `SHAppBarMessage` finds. Otherwise
/// the message would reach our own window, and its shared memory could not be passed on.
pub fn with_explorer_tray<R>(call: impl FnOnce() -> R) -> R {
    let ours = HWND(OUR_TRAY.get() as *mut c_void);
    let Some(explorer) = explorer_tray().filter(|_| !ours.is_invalid()) else {
        return call();
    };
    // SAFETY: changes only the order of our own window.
    let _ = unsafe { SetWindowPos(ours, Some(explorer), 0, 0, 0, 0, KEEP_PLACE) };
    let result = call();
    raise(ours);
    result
}

fn raise(ours: HWND) {
    // SAFETY: changes only the order of our own window.
    let _ = unsafe { SetWindowPos(ours, Some(HWND_TOPMOST), 0, 0, 0, 0, KEEP_PLACE) };
}

impl Tray {
    /// `message` is posted to `target` whenever [`Self::icons`] may have changed.
    pub fn create(target: HWND, message: u32) -> windows::core::Result<Self> {
        let state = Rc::new(State {
            icons: RefCell::default(),
            balloons: RefCell::default(),
            marks: RefCell::default(),
            target,
            message,
            area: Cell::default(),
        });
        // Never shown. Topmost, because apps talk to the first window of this class.
        let window = Window::create(
            &WindowOptions {
                class: "Shell_TrayWnd",
                title: "",
                style: WS_POPUP,
                ex_style: WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                rect: RECT::default(),
            },
            state.clone(),
        )?;
        // SAFETY: our own live window. Without this, UIPI would drop messages from programs of
        // lower integrity if we were ever elevated.
        let filter =
            unsafe { ChangeWindowMessageFilterEx(window.hwnd(), WM_COPYDATA, MSGFLT_ALLOW, None) };
        if let Err(error) = filter {
            tracing::warn!(%error, "ChangeWindowMessageFilterEx failed");
        }
        // SAFETY: our own live window; the property goes with it. Programs look here for the window
        // that takes progress and badges.
        let named =
            unsafe { SetPropW(window.hwnd(), w!("TaskbandHWND"), Some(HANDLE(window.hwnd().0))) };
        if let Err(error) = named {
            tracing::warn!(%error, "no progress on the buttons");
        }
        OUR_TRAY.set(window.hwnd().0 as isize);
        raise(window.hwnd());
        Ok(Self { window, state })
    }

    /// Asks every program to register its icons again. The caller gets this message too.
    pub fn announce(&self) {
        // SAFETY: a static string; the broadcast does not wait for receivers.
        unsafe {
            let message = RegisterWindowMessageW(w!("TaskbarCreated"));
            let _ = SendNotifyMessageW(HWND_BROADCAST, message, WPARAM(0), LPARAM(0));
        }
    }

    /// explorer sometimes moves its taskbar back above our window.
    pub fn stay_first(&self) {
        // SAFETY: a static class name.
        let first = unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) };
        if first.is_ok_and(|first| first != self.window.hwnd()) {
            raise(self.window.hwnd());
        }
    }

    pub fn set_area(&self, area: RECT) {
        self.state.area.set(area);
    }

    /// Visible icons. Drops those whose program ended without removing them.
    pub fn icons(&self) -> Vec<TrayIcon> {
        let mut icons = self.state.icons.borrow_mut();
        // SAFETY: only asks whether the handle is still a window.
        icons.retain(|icon| unsafe { IsWindow(Some(window_of(icon.id))) }.as_bool());
        icons.iter().filter(|icon| !icon.hidden && icon.icon.is_some()).cloned().collect()
    }

    /// Those that came since the last call.
    pub fn take_balloons(&self) -> Vec<Balloon> {
        self.state.balloons.take()
    }

    pub fn mark(&self, window: HWND) -> Option<Mark> {
        self.state.marks.borrow().get(&(window.0 as isize)).cloned()
    }

    /// Forgets the marks of windows that are gone.
    pub fn keep_marks(&self, windows: impl Fn(isize) -> bool) {
        self.state.marks.borrow_mut().retain(|window, _| windows(*window));
    }

    pub fn answer(&self, id: IconId, heard: Heard) {
        let icon = self.state.icons.borrow().iter().find(|icon| icon.id == id).cloned();
        let Some(icon) = icon else { return };
        let owner = window_of(id);
        let message = match heard {
            Heard::Shown => NIN_BALLOONSHOW,
            Heard::Clicked => NIN_BALLOONUSERCLICK,
            Heard::Gone => NIN_BALLOONTIMEOUT,
        };
        let (w, l) = callback_parameters(&icon, message, rs_ui::monitor::cursor());
        // SAFETY: passes only numbers and handles. The program may bring its window to the front
        // after a click.
        unsafe {
            if heard == Heard::Clicked {
                let _ = AllowSetForegroundWindow(process_id(owner));
            }
            let _ = PostMessageW(Some(owner), icon.callback, w, l);
        }
    }

    pub fn click(&self, id: IconId, click: Click) {
        let icon = self.state.icons.borrow().iter().find(|icon| icon.id == id).cloned();
        let Some(icon) = icon else { return };
        let owner = window_of(id);
        let mut cursor = POINT::default();
        // SAFETY: `cursor` is a valid out-pointer. The permission lets the program open its menu
        // in the foreground, without which the menu would not close on a click elsewhere.
        unsafe {
            let _ = GetCursorPos(&mut cursor);
            if click == Click::Right {
                // Only whoever is in front can surely pass that on. A menu that does not get
                // there never notices a click elsewhere, and stays open.
                let _ = SetForegroundWindow(self.window.hwnd());
            }
            let _ = AllowSetForegroundWindow(process_id(owner));
        }
        let messages: &[u32] = match (click, icon.version) {
            (Click::Left, 0..=2) => &[WM_LBUTTONDOWN, WM_LBUTTONUP],
            (Click::Left, _) => &[WM_LBUTTONDOWN, WM_LBUTTONUP, NIN_SELECT],
            (Click::Double, _) => &[WM_LBUTTONDBLCLK, WM_LBUTTONUP],
            (Click::Right, 0..=2) => &[WM_RBUTTONDOWN, WM_RBUTTONUP],
            (Click::Right, _) => &[WM_RBUTTONDOWN, WM_RBUTTONUP, WM_CONTEXTMENU],
        };
        for &message in messages {
            let (w, l) = callback_parameters(&icon, message, cursor);
            // SAFETY: posting takes no pointers, and cannot block on the program.
            if let Err(error) = unsafe { PostMessageW(Some(owner), icon.callback, w, l) } {
                tracing::debug!(%error, "tray icon owner did not take the click");
            }
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        OUR_TRAY.set(0);
    }
}

fn window_of(id: IconId) -> HWND {
    // Window handles have 32 significant bits and are sign-extended to 64.
    HWND(id.window as i32 as isize as *mut c_void)
}

fn program_of(id: IconId) -> String {
    let path = process_path(process_id(window_of(id))).unwrap_or_default();
    path.rsplit('\\').next().unwrap_or_default().to_lowercase()
}

fn pack(low: i32, high: i32) -> isize {
    ((high as u32 & 0xffff) << 16 | (low as u32 & 0xffff)) as i32 as isize
}

/// Version 4 changed what the parameters of the callback message mean.
fn callback_parameters(icon: &TrayIcon, message: u32, cursor: POINT) -> (WPARAM, LPARAM) {
    if icon.version >= 4 {
        let position = pack(cursor.x, cursor.y) as usize & 0xffff_ffff;
        (WPARAM(position), LPARAM(pack(message as i32, icon.id.number as i32)))
    } else {
        (WPARAM(icon.id.number as usize), LPARAM(message as isize))
    }
}

impl WindowHandler for State {
    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        if marks::is_ours(msg) {
            if marks::hear(&mut self.marks.borrow_mut(), msg, w, l) {
                self.tell();
            }
            return Some(LRESULT(0));
        }
        if msg != WM_COPYDATA || l.0 == 0 {
            return None;
        }
        // SAFETY: for WM_COPYDATA Windows has copied the sender's structure and its data into
        // this process, and both stay valid until the message returns.
        let (kind, data) = unsafe {
            let copy = &*(l.0 as *const COPYDATASTRUCT);
            let data = if copy.lpData.is_null() {
                &[]
            } else {
                std::slice::from_raw_parts(copy.lpData.cast::<u8>(), copy.cbData as usize)
            };
            (copy.dwData, data)
        };
        let ours = match kind {
            1 => Notification::parse(data).map(|notification| {
                let accepted = self.apply(notification);
                LRESULT(accepted.into())
            }),
            3 => return Some(LRESULT(self.locate(data))),
            _ => None,
        };
        let theirs = forward(hwnd, w, l);
        Some(ours.or(theirs).unwrap_or_default())
    }
}

/// Passes the message on to explorer, if it is there.
fn forward(ours: HWND, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
    let explorer = explorer_tray().filter(|&tray| tray != ours)?;
    let mut result = 0;
    // SAFETY: `l` is the COPYDATASTRUCT we received, valid until we return. Windows copies it
    // again for explorer. The time limit keeps a hung explorer from freezing the bar.
    unsafe {
        SendMessageTimeoutW(
            explorer,
            WM_COPYDATA,
            w,
            l,
            SMTO_ABORTIFHUNG,
            FORWARD_TIMEOUT_MS,
            Some(&mut result),
        )
    };
    Some(LRESULT(result as isize))
}

impl State {
    /// Returns what `Shell_NotifyIcon` reports to the program.
    fn apply(&self, new: Notification) -> bool {
        let image = (new.flags & NIF_ICON.0 != 0).then(|| {
            // The handle belongs to the sender, which is waiting for us and so keeps it alive.
            image::from_hicon(HICON(new.icon as i32 as isize as *mut c_void)).map(Icon::from)
        });
        let (id, balloon) = (new.id, new.balloon.clone());
        let accepted = update(&mut self.icons.borrow_mut(), new, image);
        if accepted && let Some((title, text, flags)) = balloon {
            self.balloon(id, title, text, flags);
        }
        if accepted {
            self.tell();
        }
        accepted
    }

    fn tell(&self) {
        // SAFETY: posting takes no pointers.
        let _ = unsafe { PostMessageW(Some(self.target), self.message, WPARAM(0), LPARAM(0)) };
    }

    fn balloon(&self, id: IconId, title: String, text: String, flags: u32) {
        if title.is_empty() && text.is_empty() {
            return;
        }
        let icons = self.icons.borrow();
        let Some(owner) = icons.iter().find(|icon| icon.id.matches(&id)) else { return };
        let program = process_path(process_id(window_of(owner.id))).unwrap_or_default();
        self.balloons.borrow_mut().push(Balloon {
            id: owner.id,
            program,
            icon: owner.icon.clone(),
            title,
            text,
            silent: flags & NIIF_NOSOUND.0 != 0,
        });
    }

    /// `Shell_NotifyIconGetRect`, in two calls: 1 asks for the position, 2 for the far corner.
    fn locate(&self, data: &[u8]) -> isize {
        let area = self.area.get();
        match Reader(data).u32(4) {
            Some(1) => pack(area.left, area.top),
            Some(2) => pack(area.right, area.bottom),
            _ => 0,
        }
    }
}

fn update(icons: &mut Vec<TrayIcon>, new: Notification, image: Option<Option<Icon>>) -> bool {
    let index = icons.iter().position(|icon| icon.id.matches(&new.id));
    match (new.action, index) {
        (action, Some(index)) if action == NIM_DELETE.0 => {
            icons.remove(index);
            return true;
        }
        (action, Some(index)) if action == NIM_SETVERSION.0 => {
            icons[index].version = new.version;
            return true;
        }
        (action, None) if action == NIM_ADD.0 => icons.push(TrayIcon {
            id: new.id,
            icon: None,
            tip: String::new(),
            program: program_of(new.id),
            callback: 0,
            version: 0,
            hidden: false,
        }),
        // Programs re-add an icon after "TaskbarCreated" without deleting it first.
        (action, Some(_)) if action == NIM_ADD.0 || action == NIM_MODIFY.0 => {}
        // "No such icon" makes well-behaved programs add it again.
        _ => return false,
    }
    let index = index.unwrap_or(icons.len() - 1);
    let icon = &mut icons[index];
    if new.id.window != 0 {
        icon.id = new.id;
    }
    if let Some(image) = image {
        icon.icon = image;
    }
    if new.flags & NIF_TIP.0 != 0 {
        icon.tip = new.tip;
    }
    if new.flags & NIF_MESSAGE.0 != 0 {
        icon.callback = new.callback;
    }
    if let Some(hidden) = new.hidden {
        icon.hidden = hidden;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(action: u32, window: u32, number: u32, flags: u32) -> Vec<u8> {
        let mut data = vec![0u8; 8 + 956];
        let mut put = |offset: usize, value: u32| {
            data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        };
        put(4, action);
        put(8, 956);
        put(12, window);
        put(16, number);
        put(20, flags);
        put(24, 0x8001);
        data
    }

    #[test]
    fn layout_matches_the_windows_structure() {
        use std::mem::offset_of;
        use windows::Win32::UI::Shell::NOTIFYICONDATAW;
        // The message is the 32-bit layout: handles shrink by 4 bytes and padding disappears.
        // Past the three leading handles the 64-bit structure is 16 bytes ahead.
        assert_eq!(offset_of!(NOTIFYICONDATAW, szTip) - 16, 24);
        assert_eq!(offset_of!(NOTIFYICONDATAW, dwState) - 16, 280);
        assert_eq!(offset_of!(NOTIFYICONDATAW, szInfo) - 16, 288);
        assert_eq!(offset_of!(NOTIFYICONDATAW, Anonymous) - 16, 800);
        assert_eq!(offset_of!(NOTIFYICONDATAW, szInfoTitle) - 16, 804);
        assert_eq!(offset_of!(NOTIFYICONDATAW, dwInfoFlags) - 16, 932);
        assert_eq!(offset_of!(NOTIFYICONDATAW, guidItem) - 16, 936);
    }

    #[test]
    fn truncated_messages_are_refused() {
        let full = message(NIM_ADD.0, 5, 1, NIF_TIP.0 | NIF_GUID.0);
        assert!(Notification::parse(&full).is_some());
        for length in [0, 7, 30, 200] {
            assert!(Notification::parse(&full[..length]).is_none());
        }
    }

    #[test]
    fn messages_at_icons() {
        let mut data = message(NIM_MODIFY.0, 5, 1, NIF_INFO.0);
        for (offset, text) in [(8 + 288, "hi there"), (8 + 804, "Title")] {
            for (index, unit) in text.encode_utf16().enumerate() {
                data[offset + index * 2..][..2].copy_from_slice(&unit.to_le_bytes());
            }
        }
        let parsed = Notification::parse(&data).unwrap();
        assert_eq!(parsed.balloon, Some(("Title".into(), "hi there".into(), 0)));
        assert_eq!(Notification::parse(&message(NIM_MODIFY.0, 5, 1, 0)).unwrap().balloon, None);
    }

    #[test]
    fn icon_life_cycle() {
        let mut icons = Vec::new();
        let mut send = |action, flags, change: &dyn Fn(&mut Notification)| {
            let mut new = Notification::parse(&message(action, 5, 1, flags)).unwrap();
            change(&mut new);
            let accepted = update(&mut icons, new, None);
            (accepted, icons.clone())
        };
        let none = |_: &mut Notification| {};
        assert!(!send(NIM_MODIFY.0, 0, &none).0, "modify before add");
        let (added, icons) = send(NIM_ADD.0, NIF_MESSAGE.0, &none);
        assert!(added);
        assert_eq!(icons[0].callback, 0x8001);
        let (_, icons) = send(NIM_MODIFY.0, NIF_TIP.0, &|new| new.tip = "tip".into());
        assert_eq!((icons[0].tip.as_str(), icons[0].callback), ("tip", 0x8001));
        let (_, icons) = send(NIM_SETVERSION.0, 0, &|new| new.version = 4);
        assert_eq!(icons[0].version, 4);
        let (again, icons) = send(NIM_ADD.0, 0, &none);
        assert!(again && icons.len() == 1, "no duplicate after TaskbarCreated");
        let (deleted, icons) = send(NIM_DELETE.0, 0, &none);
        assert!(deleted && icons.is_empty());
        assert!(!send(NIM_DELETE.0, 0, &none).0);
    }

    #[test]
    fn callback_layout_depends_on_version() {
        let id = IconId { window: 5, number: 7, guid: 0 };
        let mut icon = TrayIcon {
            id,
            icon: None,
            tip: String::new(),
            program: String::new(),
            callback: 1,
            version: 0,
            hidden: false,
        };
        let cursor = POINT { x: -2, y: 300 };
        let (w, l) = callback_parameters(&icon, WM_RBUTTONUP, cursor);
        assert_eq!((w.0, l.0), (7, WM_RBUTTONUP as isize));
        icon.version = 4;
        let (w, l) = callback_parameters(&icon, WM_CONTEXTMENU, cursor);
        assert_eq!((w.0, l.0), (300 << 16 | 0xfffe, 7 << 16 | WM_CONTEXTMENU as isize));
    }
}
