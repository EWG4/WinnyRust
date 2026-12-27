//! Windows-key shortcuts that explorer.exe would handle. Only while rs-shell is the shell.

use rs_system::registry;
use windows::Win32::{
    Foundation::HWND,
    System::Registry::HKEY_CURRENT_USER,
    UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
        VIRTUAL_KEY, VK_1, VK_A, VK_B, VK_D, VK_DOWN, VK_E, VK_ESCAPE, VK_F, VK_F4, VK_HOME, VK_I,
        VK_LEFT, VK_M, VK_N, VK_OEM_1, VK_OEM_COMMA, VK_OEM_PERIOD, VK_OEM_PLUS, VK_P, VK_PAUSE,
        VK_Q, VK_R, VK_RETURN, VK_RIGHT, VK_S, VK_SNAPSHOT, VK_TAB, VK_U, VK_UP, VK_V, VK_W, VK_X,
        VK_Y, VK_Z,
    },
};

use crate::{actions::Snap, bar::Panel};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Files,
    Tasks,
    Search,
    Run,
    ShowDesktop,
    /// All but the active window.
    OnlyThis,
    Panel(Panel),
    PowerMenu,
    Switch(Switch),
    Snap(Snap),
    NextMonitor,
    /// The program at this position, from 0.
    Program(usize),
    Launch(&'static str),
    /// The page with the solar system.
    Orbit,
    /// Choose a part of the screen.
    Snip,
    /// All of it, into a file at once.
    Screenshot,
    NewDesktop,
    CloseDesktop,
    /// This many to the right.
    Desktop(isize),
}

/// How the switcher was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    Next,
    Previous,
    /// Win+Tab: stays open without holding a key.
    Stay,
}

/// Only the Windows key.
const NONE: HOT_KEY_MODIFIERS = HOT_KEY_MODIFIERS(0);

const KEYS: [(HOT_KEY_MODIFIERS, VIRTUAL_KEY, Action); 38] = [
    (NONE, VK_E, Action::Files),
    (NONE, VK_ESCAPE, Action::Tasks),
    (NONE, VK_R, Action::Run),
    (NONE, VK_S, Action::Search),
    (NONE, VK_Q, Action::Search),
    (NONE, VK_F, Action::Search),
    (NONE, VK_D, Action::ShowDesktop),
    (NONE, VK_M, Action::ShowDesktop),
    (MOD_SHIFT, VK_M, Action::ShowDesktop),
    (NONE, VK_OEM_COMMA, Action::ShowDesktop),
    (NONE, VK_HOME, Action::OnlyThis),
    (NONE, VK_A, Action::Panel(Panel::Quick)),
    (NONE, VK_N, Action::Panel(Panel::Notices)),
    (NONE, VK_B, Action::Panel(Panel::Overflow)),
    (NONE, VK_V, Action::Panel(Panel::Clips)),
    (NONE, VK_OEM_PERIOD, Action::Panel(Panel::Emoji)),
    (NONE, VK_OEM_1, Action::Panel(Panel::Emoji)),
    (NONE, VK_Z, Action::Panel(Panel::Layouts)),
    (NONE, VK_Y, Action::Panel(Panel::Spaces)),
    (NONE, VK_X, Action::PowerMenu),
    (NONE, VK_I, Action::Launch("ms-settings:")),
    (NONE, VK_U, Action::Launch("ms-settings:easeofaccess")),
    (NONE, VK_PAUSE, Action::Launch("ms-settings:about")),
    (NONE, VK_P, Action::Launch("DisplaySwitch.exe")),
    (NONE, VK_OEM_PLUS, Action::Launch("magnify.exe")),
    (MOD_CONTROL, VK_RETURN, Action::Launch("narrator.exe")),
    (NONE, VK_W, Action::Launch(rs_ui::shell::WIDGETS)),
    (MOD_SHIFT, VK_S, Action::Snip),
    (MOD_SHIFT, VK_E, Action::Orbit),
    (NONE, VK_SNAPSHOT, Action::Screenshot),
    (MOD_CONTROL, VK_D, Action::NewDesktop),
    (MOD_CONTROL, VK_F4, Action::CloseDesktop),
    (MOD_CONTROL, VK_LEFT, Action::Desktop(-1)),
    (MOD_CONTROL, VK_RIGHT, Action::Desktop(1)),
    (NONE, VK_LEFT, Action::Snap(Snap::Left)),
    (NONE, VK_RIGHT, Action::Snap(Snap::Right)),
    (NONE, VK_UP, Action::Snap(Snap::Up)),
    (NONE, VK_DOWN, Action::Snap(Snap::Down)),
];
const FIRST: i32 = 100;
const PROGRAMS: i32 = 200;
const TASKS: i32 = 300;
const SNIP: i32 = 301;
const MONITOR: i32 = 302;
const SWITCH: i32 = 400;

/// `WM_HOTKEY` arrives at `hwnd`; [`action`] says what it means.
pub fn register(hwnd: HWND) {
    let register = |id: i32, modifiers: HOT_KEY_MODIFIERS, key: VIRTUAL_KEY| {
        // SAFETY: `hwnd` is our live window. Released by Windows when it goes away.
        unsafe { RegisterHotKey(Some(hwnd), id, modifiers | MOD_NOREPEAT, key.0.into()) }
    };
    let add = |id: i32, modifiers: HOT_KEY_MODIFIERS, key: VIRTUAL_KEY| {
        // Windows keeps some for itself even without explorer.exe, such as the arrows, and then
        // does nothing with them. Those work together with Alt.
        let result = register(id, MOD_WIN | modifiers, key).or_else(|_| {
            tracing::info!(?key, ?modifiers, "Windows keeps this one, so it needs Alt as well");
            register(id, MOD_WIN | MOD_ALT | modifiers, key)
        });
        if let Err(error) = result {
            tracing::warn!(%error, ?key, "a Windows-key shortcut is taken");
        }
    };
    for (index, (modifiers, key, _)) in KEYS.iter().enumerate() {
        add(FIRST + index as i32, *modifiers, *key);
    }
    for (index, key) in [VK_LEFT, VK_RIGHT].into_iter().enumerate() {
        add(MONITOR + index as i32, MOD_SHIFT, key);
    }
    // Usually taken: Windows opens its own task manager with it, whatever the shell is.
    if let Err(error) = register(TASKS, MOD_CONTROL | MOD_SHIFT, VK_ESCAPE) {
        tracing::info!(%error, "Ctrl+Shift+Esc stays with Windows");
    }
    // Windows 11 lets people choose what the key alone does.
    let snips = registry::number(
        HKEY_CURRENT_USER,
        r"Control Panel\Keyboard",
        "PrintScreenKeyForSnippingEnabled",
    );
    if snips != Some(0)
        && let Err(error) = register(SNIP, NONE, VK_SNAPSHOT)
    {
        tracing::info!(%error, "the Print key belongs to another program");
    }
    // Without explorer.exe, Windows would show a list of icons from the last century.
    for (id, modifiers) in
        [(SWITCH, MOD_ALT), (SWITCH + 1, MOD_ALT | MOD_SHIFT), (SWITCH + 2, MOD_WIN)]
    {
        // Repeats while Tab is held, which goes on through the windows.
        // SAFETY: as above.
        let result = unsafe { RegisterHotKey(Some(hwnd), id, modifiers, VK_TAB.0.into()) };
        if let Err(error) = result {
            tracing::warn!(%error, id, "a shortcut for switching windows is taken");
        }
    }
    for index in 0..9 {
        add(PROGRAMS + index, NONE, VIRTUAL_KEY(VK_1.0 + index as u16));
    }
}

pub fn action(id: i32) -> Option<Action> {
    match id {
        TASKS => Some(Action::Tasks),
        SNIP => Some(Action::Snip),
        MONITOR..304 => Some(Action::NextMonitor),
        SWITCH => Some(Action::Switch(Switch::Next)),
        401 => Some(Action::Switch(Switch::Previous)),
        402 => Some(Action::Switch(Switch::Stay)),
        PROGRAMS..210 => Some(Action::Program((id - PROGRAMS) as usize)),
        _ => KEYS.get(usize::try_from(id - FIRST).ok()?).map(|(_, _, action)| *action),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_shortcut_is_there_twice() {
        for (index, (modifiers, key, _)) in KEYS.iter().enumerate() {
            let same =
                |(m, k, _): &(HOT_KEY_MODIFIERS, VIRTUAL_KEY, Action)| m == modifiers && k == key;
            assert_eq!(KEYS.iter().filter(|entry| same(entry)).count(), 1, "{key:?}");
            assert!(action(FIRST + index as i32).is_some());
        }
        assert_eq!(action(208), Some(Action::Program(8)));
        assert_eq!(action(999), None);
    }
}
