# Phase 6: settings, search, tray arrow, tabs that leave their window

## rs-settings

The settings app of Windows cannot open a window without explorer.exe: activation hangs and then fails with `0x80040900`, and started inside its own package it ends at once. `rs-settings` takes its place.

```powershell
D:\WinnyRust\target\release\rs-settings.exe display
```

It understands our names for the pages and those of Windows (`ms-settings:display`). Whatever rs-shell starts with an `ms-settings:` address opens here. **Other programs** that open such an address still ask Windows, and get nothing in shell mode.

| Page | Changes |
|---|---|
| System | Shows the hardware, drives and version |
| Display | Resolution, scale, refresh rate, orientation, brightness of the monitor, HDR, several screens |
| Sound | Output and input device, volume, mute |
| Network & internet | Wi-Fi, proxy switch, DNS cache; shows addresses |
| Bluetooth & devices | Removes paired devices, opens the pairing wizard |
| Personalization | Wallpaper, accent color of rs-shell, dark mode, transparency, animations |
| Taskbar & Start | What is in `config.toml` for the bar |
| Installed apps | Starts uninstallers. Packaged (Store) apps are not listed |
| Time & language | Time zone, 12 or 24 hours |
| Mouse & keyboard | Speed, acceleration, wheel, double click, repeat, Sticky Keys, Num Lock |
| Power & battery | Plan, screen off, sleep |
| Privacy & security | Camera, microphone, location, advertising ID |
| Windows Update | Looks for updates and tells the service to fetch them |

Rows with an arrow open a control panel of Windows. A new resolution, refresh rate or orientation goes back by itself after 15 seconds. It is written down only after "Keep changes", so even a restart brings the old one back.

Every page is a list of rows (`model.rs`, `pages/`). Pages are built, and actions run, on threads of their own.

## Search

The magnifier, Win+S, Win+R and Alt+Space open a window of its own (`rs-launcher --search`). Start shows the same results while typing.

- The best match with its actions beside it; then apps, settings, files, commands and the web. Tab goes to the next group.
- Files are found by name in the user's folders, without an index, for up to 6 seconds.
- `12*(3+4)` is calculated, `>dir` runs in a console.
- "Search the web" opens Google in the browser, and only then sends the text.
- Most used apps are counted in `%LOCALAPPDATA%\rs-shell\cache\usage.bin`.

## Tray icons

All are behind the arrow. Drag one to the bar to keep it there, and off the bar to hide it again. The setting is `tray_shown` under `[bar]`; the old `tray_icons` is ignored.

## Tabs of rs-files

Drag a tab out of the title bar for a window of its own, or onto the title bar of another window to put it there. It keeps its history. Escape cancels.

## Also fixed

The bar stayed invisible after the resolution changed, until something in it changed: a repaint asked for while a window is hidden is lost.

## Measured in the VM on 2026-12-25, in shell mode

| | Working set | Private | Processor in 8 s |
|---|---|---|---|
| rs-bar | 12.5 MB | 7.2 MB | 0 ms |
| rs-desktop | 4.0 MB | 5.4 MB | 0 ms |
| rs-shell-boot | 9.7 MB | 1.6 MB | 0 ms |
| Together | 26.2 MB | 14.2 MB | 0 ms |

## Tried in the VM, and not

Tried with the mouse: search, tray arrow and dragging an icon to the bar, a tab out of and back into a window, seconds in the clock, resolution with the automatic return.

Only read, never changed by a test: brightness, HDR, scale, orientation, sound devices, power, time zone, privacy. Not tried at all: Wi-Fi, Bluetooth, uninstalling, several screens, looking for updates.
