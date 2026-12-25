# Phase 19: the sounds of Windows

explorer.exe makes some sounds that nobody made without it. Which file is played, or none, is up to the
sound scheme of the user (`rs-bar/src/sounds.rs`).

- Devices (USB, screens, Bluetooth): connected, removed, and one that does not work. The parts of one
  device make one sound.
- Battery: at 10 % and 5 %, with a notification.
- Volume: when the slider is let go.
- Notifications: the sound that the app asks for. Alarms and calls ring until the card is closed, at most
  a minute, also in "do not disturb".
- Emptying the recycle bin, if the scheme has a sound for that.
- Beeps of programs, UAC and unlocking were always there: other parts of Windows make them.

## Notifications and Store apps

`ShellAppRuntime.exe` shows notifications itself. While it runs, ours only go into the list, so nothing
comes twice. What we have shown is removed from the list of Windows, or it would come again when a Store
app is opened.

Measured in the VM with the level of the sound output: a device pulled out and plugged in, a message, a
silent one and an alarm, with and without `ShellAppRuntime.exe`. Not tried: a battery, a broken device.

297 tests.
