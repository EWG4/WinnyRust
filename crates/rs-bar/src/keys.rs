//! Writing into the program that has the keyboard, as if the user had typed it.

use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_V,
};

fn event(key: VIRTUAL_KEY, unit: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    let key = KEYBDINPUT { wVk: key, wScan: unit, dwFlags: flags, ..Default::default() };
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: key } }
}

fn send(events: &[INPUT]) {
    // SAFETY: the slice is initialized, and the size is that of its elements.
    let sent = unsafe { SendInput(events, size_of::<INPUT>() as i32) } as usize;
    if sent != events.len() {
        tracing::warn!("a program with higher rights did not take the keys");
    }
}

pub fn write(text: &str) {
    let events: Vec<INPUT> = text
        .encode_utf16()
        .flat_map(|unit| {
            [KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP]
                .map(|flags| event(VIRTUAL_KEY(0), unit, flags))
        })
        .collect();
    send(&events);
}

/// Ctrl+V.
pub fn paste() {
    let down = KEYBD_EVENT_FLAGS(0);
    send(&[
        event(VK_CONTROL, 0, down),
        event(VK_V, 0, down),
        event(VK_V, 0, KEYEVENTF_KEYUP),
        event(VK_CONTROL, 0, KEYEVENTF_KEYUP),
    ]);
}
