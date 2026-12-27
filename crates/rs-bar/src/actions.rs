//! What the window buttons do.

use rs_ipc::config::Edge;
use rs_ui::{
    host,
    menu::{self, Item},
    monitor::Screen,
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
            Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow},
        },
        System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
            QueryFullProcessImageNameW, TerminateProcess,
        },
        UI::WindowsAndMessaging::{
            ARW_HIDE, ASFW_ANY, AllowSetForegroundWindow, EnumChildWindows, FlashWindow,
            GA_ROOTOWNER, GWL_EXSTYLE, GetAncestor, GetClassNameW, GetForegroundWindow,
            GetLastActivePopup, GetShellWindow, GetWindowLongW, GetWindowPlacement, GetWindowRect,
            HWND_NOTOPMOST, HWND_TOPMOST, IsIconic, IsZoomed, MINIMIZEDMETRICS,
            MINIMIZEDMETRICS_ARRANGE, PostMessageW, SPI_GETMINIMIZEDMETRICS,
            SPI_SETMINIMIZEDMETRICS, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOWMINNOACTIVE,
            SW_SHOWNOACTIVATE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
            SWP_NOZORDER, SetForegroundWindow, SetWindowPlacement, SetWindowPos, ShowWindowAsync,
            SwitchToThisWindow, SystemParametersInfoW, WINDOW_EX_STYLE, WINDOWPLACEMENT, WM_CLOSE,
            WPF_ASYNCWINDOWPLACEMENT, WPF_SETMINPOSITION, WS_EX_TOPMOST,
        },
    },
    core::{BOOL, PWSTR},
};

use crate::{
    bar::Slot,
    genie,
    jump::{self, Entry, Jumps},
    monitors::{self, Monitor},
    windows_list::{WindowInfo, process_id},
};

/// The taskbar window behind the foreground window, which may be one of its dialogs.
pub fn active_window() -> HWND {
    // SAFETY: handles are passed by value; null in gives null out.
    unsafe { GetAncestor(GetForegroundWindow(), GA_ROOTOWNER) }
}

/// Left click: minimize the active window, otherwise bring the window to the front.
///
/// Other apps' windows are changed only through calls that do not wait for them.
pub fn toggle(hwnd: HWND) {
    // SAFETY: all calls take handles by value and tolerate stale ones.
    unsafe {
        let minimized = IsIconic(hwnd).as_bool();
        if hwnd == active_window() && !minimized {
            minimize(hwnd);
        } else {
            activate(hwnd, minimized);
        }
    }
}

fn minimize(hwnd: HWND) {
    genie::before_down(hwnd);
    // SAFETY: the handle is passed by value and may be stale.
    let _ = unsafe { ShowWindowAsync(hwnd, SW_MINIMIZE) };
}

fn activate(hwnd: HWND, minimized: bool) {
    if !minimized {
        return bring_up(hwnd, false);
    }
    let handle = hwnd.0 as isize;
    genie::up(hwnd, move || bring_up(HWND(handle as *mut _), true));
}

fn bring_up(hwnd: HWND, minimized: bool) {
    // SAFETY: as in `toggle`. Windows lets the process that received the last input event
    // change the foreground window. A click on the bar makes that us, so no tricks such as
    // AttachThreadInput or synthetic key presses are needed.
    unsafe {
        if minimized && !ShowWindowAsync(hwnd, SW_RESTORE).as_bool() {
            // It has higher rights than we do. This is the one way that Windows allows, also for
            // its question whether a program may change the computer.
            return SwitchToThisWindow(hwnd, true);
        }
        // A modal dialog has to get the focus, not the window it blocks.
        if !SetForegroundWindow(GetLastActivePopup(hwnd)).as_bool() {
            tracing::debug!(?hwnd, "foreground change refused");
            let _ = FlashWindow(hwnd, true);
        }
    }
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    /// Undocumented, but unchanged since Windows NT and used by every shell. Names the window
    /// that shows the running programs. Windows forgets it together with the window.
    fn SetTaskmanWindow(hwnd: HWND) -> BOOL;
}

/// Without a taskbar, Windows shows minimized windows as small boxes above the lower edge of the
/// screen. It takes both to stop that: `ARW_HIDE`, and a window that stands for the taskbar.
pub fn hide_minimized(taskbar: HWND, windows: &[WindowInfo]) {
    let size = size_of::<MINIMIZEDMETRICS>() as u32;
    let mut metrics = MINIMIZEDMETRICS { cbSize: size, ..Default::default() };
    // SAFETY: the structure knows its size and outlives both calls.
    let done = unsafe {
        let data = Some((&raw mut metrics).cast());
        SystemParametersInfoW(SPI_GETMINIMIZEDMETRICS, size, data, Default::default()).and_then(
            |()| {
                metrics.iArrange = MINIMIZEDMETRICS_ARRANGE(metrics.iArrange.0 | ARW_HIDE);
                let data = Some((&raw mut metrics).cast());
                SystemParametersInfoW(SPI_SETMINIMIZEDMETRICS, size, data, Default::default())
            },
        )
    };
    if let Err(error) = done {
        tracing::warn!(%error, "minimized windows stay visible");
    }
    // The host of Store apps has one already, which does as well.
    // SAFETY: our own live window.
    if !unsafe { SetTaskmanWindow(taskbar) }.as_bool() && !host::is_owner(host::PROGRAM) {
        let error = windows::core::Error::from_thread();
        tracing::warn!(%error, "minimized windows stay visible");
    }
    for window in windows.iter().filter(|window| window.minimized) {
        tuck_away(window.hwnd);
    }
}

/// For a window that was minimized while there was no taskbar, and so still is a box.
fn tuck_away(hwnd: HWND) {
    /// Where Windows itself puts them.
    const AWAY: POINT = POINT { x: -32000, y: -32000 };
    let mut place =
        WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    // SAFETY: the structure knows its size and outlives both calls. The change is queued to the
    // window's own thread, so a hung app cannot block the bar.
    let done = unsafe {
        GetWindowPlacement(hwnd, &mut place).and_then(|()| {
            if place.ptMinPosition == AWAY || !IsIconic(hwnd).as_bool() {
                return Ok(());
            }
            place.ptMinPosition = AWAY;
            place.flags |= WPF_SETMINPOSITION | WPF_ASYNCWINDOWPLACEMENT;
            place.showCmd = SW_SHOWMINNOACTIVE.0 as u32;
            SetWindowPlacement(hwnd, &place)
        })
    };
    if let Err(error) = done {
        tracing::debug!(%error, ?hwnd, "a minimized window stays visible");
    }
}

/// Brings a window chosen in the preview to the front.
pub fn bring_to_front(hwnd: HWND) {
    // SAFETY: the handle is passed by value and may be stale.
    activate(hwnd, unsafe { IsIconic(hwnd) }.as_bool());
}

/// Puts a window above the others without giving it the keyboard: while something is dragged,
/// Windows leaves the foreground to the program it comes from.
pub fn raise(hwnd: HWND) {
    let keep = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
    // SAFETY: as in `toggle`.
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_SHOWNOACTIVATE);
        }
        let topmost = WINDOW_EX_STYLE(GetWindowLongW(hwnd, GWL_EXSTYLE) as u32);
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, keep);
        if !topmost.contains(WS_EX_TOPMOST) {
            let _ = SetWindowPos(hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, keep);
        }
    }
}

/// Asks the program to close the window. Fails with "access denied" if it runs elevated.
pub fn close(hwnd: HWND) -> windows::core::Result<()> {
    // SAFETY: posting takes no pointers.
    unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) }
}

/// Lets a program we are about to ask for something take the foreground.
pub fn share_foreground_right() {
    // SAFETY: no pointers. Only works right after input to this process, which is the case.
    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}

/// What was chosen in a program's menu and is not about one of its windows.
#[derive(Debug, Clone, PartialEq)]
pub enum MenuChoice {
    Launch,
    LaunchElevated,
    ShowFile,
    TogglePin,
    /// A task of the program, or a file it had open.
    Jump(Entry),
    /// Puts a window on another virtual desktop. One more than there are makes a new one.
    ToDesktop(HWND, usize),
    Nothing,
}

const LAUNCH: u32 = 1;
const ELEVATED: u32 = 2;
const SHOW_FILE: u32 = 3;
const PIN: u32 = 4;
const CLOSE_ALL: u32 = 5;
/// Ids for windows are `(index + 1) * STRIDE + action`.
const STRIDE: u32 = 16;
/// Tasks count from here, recent files from the second one.
const JUMPS: u32 = 100_000;
const RECENT: u32 = 200_000;
/// Windows count in hundreds, their desktops in ones.
const DESKTOPS: u32 = 300_000;
const RESTORE: u32 = 1;
const MINIMIZE: u32 = 2;
const MAXIMIZE: u32 = 3;
const MOVE: u32 = 4;
const CLOSE: u32 = 5;
const KILL: u32 = 6;

/// Maximized windows fill the free part of their screen again after the bar has moved. Windows
/// does that only sometimes when a program sets the work area.
pub fn refit_maximized(windows: &[WindowInfo]) {
    for hwnd in windows.iter().map(|window| window.hwnd) {
        let mut now = RECT::default();
        // SAFETY: a valid out-pointer; handles are passed by value.
        let is_maximized = unsafe {
            GetWindowRect(hwnd, &mut now).is_ok()
                && IsZoomed(hwnd).as_bool()
                && !IsIconic(hwnd).as_bool()
        };
        // SAFETY: passed by value.
        let screen = Screen::of(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) });
        // A game that covers exactly the screen stays as it is.
        if !is_maximized || now == screen.rect {
            continue;
        }
        let (over, work) = (rs_ui::frame::overhang(hwnd), screen.work);
        let (left, top) = (work.left - over, work.top - over);
        let (width, height) = (work.right + over - left, work.bottom + over - top);
        if now == (RECT { left, top, right: left + width, bottom: top + height }) {
            continue;
        }
        let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
        // SAFETY: handles are passed by value, and the call does not wait for the window.
        if let Err(error) = unsafe { SetWindowPos(hwnd, None, left, top, width, height, flags) } {
            tracing::debug!(%error, "a maximized window stays where it was");
        }
    }
}

/// Right click on a program's button.
pub fn show_menu(
    slot: &Slot,
    pinned: bool,
    desktops: (usize, usize),
    at: POINT,
    bar: Edge,
) -> MenuChoice {
    let windows = slot.handles();
    let is_file = slot.launch.contains(r":\") && !slot.launch.starts_with("shell:");
    // Decided before the menu opens: by the time the user picks "Force close", the handle could
    // belong to a different window.
    let processes: Vec<u32> = windows.iter().map(|(hwnd, _)| app_process(*hwnd)).collect();
    let Jumps { tasks, recent } = jump::of(slot);
    let entries = |list: &[Entry], first: u32, glyph: char| -> Vec<Item> {
        let item = |(index, entry): (usize, &Entry)| {
            Item::new(first + index as u32, label(&entry.title)).glyph(glyph)
        };
        list.iter().enumerate().map(item).collect()
    };
    let mut items = Vec::new();
    if !recent.is_empty() {
        let files = entries(&recent, RECENT, '\u{E8A5}');
        items.push(Item::submenu("Recent", files).glyph('\u{E81C}'));
    }
    items.extend(entries(&tasks, JUMPS, '\u{E8A7}'));
    if !items.is_empty() {
        items.push(Item::separator());
    }
    for (index, (hwnd, title)) in windows.iter().enumerate() {
        let actions = window_items(index as u32, *hwnd, processes[index], desktops);
        if windows.len() == 1 {
            items.extend(actions);
        } else {
            items.push(Item::submenu(label(title), actions).glyph('\u{E737}'));
        }
    }
    if !windows.is_empty() {
        items.push(Item::separator());
    }
    let open = if windows.is_empty() { "Open" } else { "New window" };
    // Some programs, such as browsers, have this among their own tasks.
    if !tasks.iter().any(|task| task.title.trim().eq_ignore_ascii_case(open)) {
        items.push(Item::new(LAUNCH, open).glyph('\u{E8A7}').enabled(!slot.launch.is_empty()));
    }
    items.push(Item::new(ELEVATED, "Run as administrator").glyph('\u{E7EF}').enabled(is_file));
    items.push(Item::new(SHOW_FILE, "Open file location").glyph('\u{E838}').enabled(is_file));
    let (text, glyph) =
        if pinned { ("Unpin from taskbar", '\u{E77A}') } else { ("Pin to taskbar", '\u{E718}') };
    items.push(Item::new(PIN, text).glyph(glyph).enabled(!slot.launch.is_empty()));
    if windows.len() > 1 {
        items.push(Item::separator());
        items.push(Item::new(CLOSE_ALL, "Close all windows").glyph('\u{E8BB}'));
    }
    match menu::show_beside(items, at, bar) {
        Some(LAUNCH) => return MenuChoice::Launch,
        Some(ELEVATED) => return MenuChoice::LaunchElevated,
        Some(SHOW_FILE) => return MenuChoice::ShowFile,
        Some(PIN) => return MenuChoice::TogglePin,
        Some(CLOSE_ALL) => windows.iter().for_each(|(hwnd, _)| report(close(*hwnd))),
        Some(id) if id >= DESKTOPS => {
            let (index, desktop) = ((id - DESKTOPS) / 100, (id - DESKTOPS) % 100);
            if let Some((hwnd, _)) = windows.get(index as usize) {
                return MenuChoice::ToDesktop(*hwnd, desktop as usize);
            }
        }
        Some(id) if id >= JUMPS => {
            let (list, index) =
                if id >= RECENT { (recent, id - RECENT) } else { (tasks, id - JUMPS) };
            if let Some(entry) = list.into_iter().nth(index as usize) {
                return MenuChoice::Jump(entry);
            }
        }
        Some(id) if id >= STRIDE => {
            let index = (id / STRIDE - 1) as usize;
            if let (Some((hwnd, _)), Some(&pid)) = (windows.get(index), processes.get(index)) {
                report(run_item(*hwnd, pid, id % STRIDE));
            }
        }
        _ => {}
    }
    MenuChoice::Nothing
}

fn report(result: windows::core::Result<()>) {
    if let Err(error) = result {
        tracing::warn!(%error, "the action failed");
    }
}

/// A window title as menu text.
fn label(title: &str) -> String {
    const MAX: usize = 48;
    let mut text: String = title.chars().take(MAX).collect();
    if text.len() < title.len() {
        text.push('\u{2026}');
    }
    text
}

fn window_items(index: u32, hwnd: HWND, pid: u32, desktops: (usize, usize)) -> Vec<Item> {
    // SAFETY: handles are passed by value.
    let (minimized, maximized, shell) =
        unsafe { (IsIconic(hwnd).as_bool(), IsZoomed(hwnd).as_bool(), GetShellWindow()) };
    // Killing the shell's process would take the whole desktop down with a folder window.
    let killable = pid != 0 && pid != process_id(shell);
    let id = |action: u32| (index + 1) * STRIDE + action;
    let name = process_name(pid).unwrap_or_else(|| "this program".into());
    let kill = Item::new(id(KILL), format!("End {name} now")).glyph('\u{E7BA}').danger();
    let (current, count) = desktops;
    let to_desktop = (0..=count)
        .filter(|desktop| *desktop != current)
        .map(|desktop| {
            let id = DESKTOPS + index * 100 + desktop as u32;
            if desktop == count {
                Item::new(id, "New desktop").glyph('\u{E710}')
            } else {
                Item::new(id, format!("Desktop {}", desktop + 1)).glyph('\u{E7F4}')
            }
        })
        .collect();
    vec![
        Item::new(id(RESTORE), "Restore").glyph('\u{E923}').enabled(minimized || maximized),
        Item::new(id(MINIMIZE), "Minimize").glyph('\u{E921}').enabled(!minimized),
        Item::new(id(MAXIMIZE), "Maximize").glyph('\u{E922}').enabled(!maximized),
        Item::new(id(MOVE), "Move to next monitor")
            .glyph('\u{E7F4}')
            .enabled(monitors::all().len() > 1),
        Item::submenu("Move to desktop", to_desktop).glyph('\u{E7C4}'),
        Item::new(id(CLOSE), "Close window").glyph('\u{E8BB}'),
        // Unsaved work is lost, so it takes a second step.
        Item::submenu("Force close", if killable { vec![kill] } else { Vec::new() })
            .glyph('\u{E74D}'),
    ]
}

fn run_item(hwnd: HWND, pid: u32, action: u32) -> windows::core::Result<()> {
    if process_id(hwnd) == 0 {
        return Ok(()); // closed while the menu was open
    }
    // SAFETY: handles are passed by value and may be stale by now; the calls then just fail.
    unsafe {
        match action {
            RESTORE => activate(hwnd, true),
            MINIMIZE => minimize(hwnd),
            MAXIMIZE => _ = ShowWindowAsync(hwnd, SW_MAXIMIZE),
            MOVE => move_to_next_monitor(hwnd),
            CLOSE => close(hwnd)?,
            KILL if app_process(hwnd) == pid => kill(pid)?,
            _ => {}
        }
    }
    Ok(())
}

/// The process to kill for a window. UWP windows belong to a host process shared by all UWP
/// apps; the app itself owns a child window inside.
fn app_process(hwnd: HWND) -> u32 {
    let host = process_id(hwnd);
    let mut class = [0u16; 64];
    // SAFETY: the buffer length is passed with it.
    let length = unsafe { GetClassNameW(hwnd, &mut class) } as usize;
    if String::from_utf16_lossy(&class[..length]) != "ApplicationFrameWindow" {
        return host;
    }

    struct Search {
        host: u32,
        app: u32,
    }
    unsafe extern "system" fn visit(child: HWND, search: LPARAM) -> BOOL {
        // SAFETY: `search` is the value passed below, which nothing else uses meanwhile.
        let search = unsafe { &mut *(search.0 as *mut Search) };
        let pid = process_id(child);
        if pid != search.host {
            search.app = pid;
        }
        (search.app == 0).into()
    }
    // 0 (nothing to kill) if there is no app window: never the shared host.
    let mut search = Search { host, app: 0 };
    // SAFETY: `search` outlives the call, which invokes the callback synchronously.
    let _ = unsafe { EnumChildWindows(Some(hwnd), Some(visit), LPARAM(&raw mut search as isize)) };
    search.app
}

/// The file name of a running program.
fn process_name(pid: u32) -> Option<String> {
    // SAFETY: the handle is ours and closed once; `length` is the size of the buffer.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = [0u16; 1024];
        let mut length = buffer.len() as u32;
        let text = PWSTR(buffer.as_mut_ptr());
        let result = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, text, &mut length);
        let _ = CloseHandle(process);
        result.ok()?;
        let path = String::from_utf16_lossy(&buffer[..length as usize]);
        path.rsplit('\\').next().map(str::to_owned)
    }
}

fn kill(pid: u32) -> windows::core::Result<()> {
    tracing::info!(pid, "force close");
    // SAFETY: the handle is ours and closed once.
    unsafe {
        let process = OpenProcess(PROCESS_TERMINATE, false, pid)?;
        let result = TerminateProcess(process, 1);
        let _ = CloseHandle(process);
        result
    }
}

/// Minimizes every window, or brings back the ones the last call minimized.
pub fn show_desktop(windows: &[WindowInfo], hidden: &mut Vec<isize>) {
    let open: Vec<&WindowInfo> = windows.iter().filter(|window| !window.minimized).collect();
    // SAFETY: handles are passed by value and may be stale.
    unsafe {
        if open.is_empty() {
            // Last in front was minimized first.
            for hwnd in hidden.drain(..).rev() {
                let _ = ShowWindowAsync(HWND(hwnd as *mut _), SW_RESTORE);
            }
            return;
        }
        *hidden = open.iter().map(|window| window.hwnd.0 as isize).collect();
        for window in open {
            let _ = ShowWindowAsync(window.hwnd, SW_MINIMIZE);
        }
    }
}

/// Where Win+arrow puts the active window. explorer.exe does this when it is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Snap {
    Left,
    Right,
    Up,
    Down,
}

pub fn snap(to: Snap) {
    let hwnd = active_window();
    if hwnd.is_invalid() || process_id(hwnd) == std::process::id() {
        return;
    }
    // SAFETY: handles are passed by value.
    unsafe {
        let maximized = IsZoomed(hwnd).as_bool();
        let monitor = Monitor::query(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST));
        let Some(monitor) = monitor else { return };
        let quarter = (!maximized).then(|| quarter(frame(hwnd).1, monitor.work, to)).flatten();
        match (to, quarter) {
            (_, Some(place)) => put(hwnd, place),
            (Snap::Up, _) => _ = ShowWindowAsync(hwnd, SW_MAXIMIZE),
            (Snap::Down, _) if maximized => _ = ShowWindowAsync(hwnd, SW_RESTORE),
            (Snap::Down, _) => minimize(hwnd),
            (Snap::Left | Snap::Right, _) => put(hwnd, half(monitor.work, to == Snap::Left)),
        }
    }
}

/// The place of a window with and without its invisible border for resizing.
fn frame(hwnd: HWND) -> (RECT, RECT) {
    let (mut outer, mut inner) = (RECT::default(), RECT::default());
    // SAFETY: valid out-pointers with their sizes.
    unsafe {
        let _ = GetWindowRect(hwnd, &mut outer);
        let size = size_of::<RECT>() as u32;
        let frame = (&raw mut inner).cast();
        if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, frame, size).is_err() {
            inner = outer;
        }
    }
    (outer, inner)
}

/// What can be seen of a window.
pub fn visible_rect(hwnd: HWND) -> RECT {
    frame(hwnd).1
}

/// Puts what can be seen of a window exactly there: its border must not leave a gap.
pub fn put(hwnd: HWND, place: RECT) {
    // SAFETY: handles are passed by value. The changes are queued to the window's own thread,
    // so a hung program cannot block the bar.
    unsafe {
        if IsZoomed(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
        }
        let (outer, inner) = frame(hwnd);
        let left = place.left - (inner.left - outer.left);
        let top = place.top - (inner.top - outer.top);
        let right = place.right + (outer.right - inner.right);
        let bottom = place.bottom + (outer.bottom - inner.bottom);
        let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
        report(SetWindowPos(hwnd, None, left, top, right - left, bottom - top, flags));
    }
}

/// Puts the active window into a part of its screen.
pub fn arrange(hwnd: HWND, place: impl Fn(RECT) -> Option<RECT>) {
    // SAFETY: the handle is passed by value.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if process_id(hwnd) != 0
        && let Some(place) = Monitor::query(monitor).and_then(|monitor| place(monitor.work))
    {
        put(hwnd, place);
        bring_to_front(hwnd);
    }
}

pub fn active_to_next_monitor() {
    let hwnd = active_window();
    if !hwnd.is_invalid() && process_id(hwnd) != std::process::id() {
        move_to_next_monitor(hwnd);
    }
}

/// Minimizes all but the active window.
pub fn only_this(windows: &[WindowInfo]) {
    let active = active_window();
    for window in windows.iter().filter(|window| window.hwnd != active && !window.minimized) {
        // SAFETY: the handle is passed by value and may be stale.
        let _ = unsafe { ShowWindowAsync(window.hwnd, SW_MINIMIZE) };
    }
}

fn half(area: RECT, left: bool) -> RECT {
    let middle = (area.left + area.right) / 2;
    if left { RECT { right: middle, ..area } } else { RECT { left: middle, ..area } }
}

/// From a half of the screen, up and down lead to a quarter of it, and from there to the other
/// quarter or back to the half.
fn quarter(window: RECT, area: RECT, to: Snap) -> Option<RECT> {
    let near = |a: RECT, b: RECT| {
        [(a.left, b.left), (a.top, b.top), (a.right, b.right), (a.bottom, b.bottom)]
            .iter()
            .all(|(a, b)| (a - b).abs() <= 2)
    };
    let middle = (area.top + area.bottom) / 2;
    for left in [true, false] {
        let whole = half(area, left);
        let upper = RECT { bottom: middle, ..whole };
        let lower = RECT { top: middle, ..whole };
        let next = match to {
            Snap::Up if near(window, whole) => upper,
            Snap::Up if near(window, lower) => whole,
            Snap::Down if near(window, whole) => lower,
            Snap::Down if near(window, upper) => whole,
            _ => continue,
        };
        return Some(next);
    }
    None
}

/// The same place relative to the target's work area, shrunk if it would not fit.
fn translate(window: RECT, from: RECT, to: RECT) -> RECT {
    let (from_width, from_height) = (from.right - from.left, from.bottom - from.top);
    let (to_width, to_height) = (to.right - to.left, to.bottom - to.top);
    let width = (window.right - window.left).min(to_width);
    let height = (window.bottom - window.top).min(to_height);
    let place = |offset: i32, from: i32, to: i32, size: i32| {
        let scaled = i64::from(offset) * i64::from(to) / i64::from(from.max(1));
        (scaled as i32).clamp(0, to - size)
    };
    let left = to.left + place(window.left - from.left, from_width, to_width, width);
    let top = to.top + place(window.top - from.top, from_height, to_height, height);
    RECT { left, top, right: left + width, bottom: top + height }
}

fn move_to_next_monitor(hwnd: HWND) {
    // SAFETY: handles are passed by value and `rect` is a valid out-pointer. The changes are
    // queued to the window's own thread in order, so a hung app cannot block the bar.
    unsafe {
        let maximized = IsZoomed(hwnd).as_bool();
        if maximized || IsIconic(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
        }
        let current = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let monitors: Vec<Monitor> = monitors::all();
        let Some(index) = monitors.iter().position(|monitor| monitor.handle == current) else {
            return;
        };
        let (from, to) = (monitors[index], monitors[(index + 1) % monitors.len()]);
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return;
        }
        let RECT { left, top, right, bottom } = translate(rect, from.work, to.work);
        let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
        if let Err(error) = SetWindowPos(hwnd, None, left, top, right - left, bottom - top, flags) {
            tracing::warn!(%error, "could not move the window");
        }
        if maximized {
            let _ = ShowWindowAsync(hwnd, SW_MAXIMIZE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_labels() {
        assert_eq!(label("Q&A"), "Q&A");
        assert_eq!(label(&"\u{639}".repeat(80)).chars().count(), 49);
    }

    #[test]
    fn halves_cover_the_work_area() {
        let area = RECT { left: 0, top: 0, right: 1921, bottom: 1032 };
        assert_eq!(half(area, true).right, half(area, false).left);
        assert_eq!(half(area, false).right, area.right);
    }

    #[test]
    fn halves_become_quarters_and_back() {
        let area = RECT { left: 0, top: 0, right: 1000, bottom: 800 };
        let whole = half(area, false);
        let upper = quarter(whole, area, Snap::Up).unwrap();
        assert_eq!(upper, RECT { left: 500, top: 0, right: 1000, bottom: 400 });
        assert_eq!(quarter(upper, area, Snap::Down), Some(whole));
        assert_eq!(quarter(upper, area, Snap::Up), None, "then it is maximized");
        assert_eq!(quarter(area, area, Snap::Down), None);
    }

    #[test]
    fn moved_windows_stay_inside_the_target() {
        let from = RECT { left: 0, top: 36, right: 3840, bottom: 2160 };
        let to = RECT { left: -1280, top: 0, right: 0, bottom: 720 };
        let inside = |r: RECT| {
            r.left >= to.left && r.top >= to.top && r.right <= to.right && r.bottom <= to.bottom
        };
        for window in [
            RECT { left: 100, top: 100, right: 900, bottom: 700 },
            RECT { left: -8, top: 28, right: 3848, bottom: 2168 },
            RECT { left: 3500, top: 2000, right: 4500, bottom: 2600 },
        ] {
            assert!(inside(translate(window, from, to)), "{window:?}");
        }
        let small = RECT { left: 0, top: 36, right: 400, bottom: 336 };
        assert_eq!(
            translate(small, from, to),
            RECT { left: -1280, top: 0, right: -880, bottom: 300 }
        );
    }
}
