# Phase 7: all settings, and what explorer.exe did besides

Nothing here uses code of Windows. The pages of its settings were read on screen to know which options there are; ours are written from scratch and change the documented interfaces, or the registry values behind them.

## rs-settings

113 pages in the same eleven groups as Windows. `ms-settings:` links and `rs-settings.exe <page>` lead to them, with the names Windows uses (`display`, `network-wifi`, `windowsupdate`...).

- The search at the top finds every row of every page. The list is in `%LOCALAPPDATA%\rs-shell\cache\settings.txt`; Start and the search window read it too. `rs-settings --index` writes it anew.
- Back button, and a path at the top that can be clicked.
- A small shield marks what needs administrator rights. A second copy of the program does only that one thing (`rs-settings --admin ...`), after Windows has asked. What it does is in the log.
- Dangerous things ask first: resetting the network, removing an account, turning the firewall off.

| Module | Pages |
|---|---|
| `pages/system.rs`, `display.rs`, `sound.rs`, `storage.rs`, `power.rs` | System |
| `pages/devices.rs`, `input.rs` | Bluetooth & devices, typing |
| `pages/network.rs` | Network & internet |
| `pages/personal.rs`, `taskbar.rs` | Personalization |
| `pages/apps.rs`, `accounts.rs`, `time.rs`, `gaming.rs`, `access.rs`, `privacy.rs`, `update.rs` | the others |

## New in the bar

| | How | Module |
|---|---|---|
| Notifications of tray icons and apps, with a list | the bell, Win+N | `notices.rs`, `toasts.rs` |
| Quick settings | button in the sound and network cards, Win+Alt+A | `quick.rs` |
| Clipboard history, in memory only | Win+V | `clips.rs` |
| Emoji and signs | Win+. | `emoji.rs` |
| Screenshot of a part, a window or everything | Win+Shift+S, Print | `snip.rs` |
| The whole screen into a file | Win+Print | `snip.rs` |
| Virtual desktops | Win+Ctrl+D, Win+Ctrl+arrows, Win+Ctrl+F4, Win+Tab | `desktops.rs` |
| Ways to divide the screen | Win+Z | `layouts.rs` |
| Tasks and recent files of a program | right click on its button | `jump.rs` |
| Night light, tint, color filters | settings | `screen.rs` |
| Media keys, and what is playing | keys, quick settings | `media.rs` |
| A drive that is plugged in | notification, or its folder opens | `drives.rs` |
| Hiding by itself | settings, `autohide` | `bar.rs` |
| Other time zones | below the calendar | `clock.rs` |

The arrow for hidden icons keeps away from the round end of its island, and from the network symbol.

Start has folders next to the power buttons, a picture of the user, and can leave out recent files. The desktop shows This PC, Network, Control Panel and the user's folder if wanted, all six ways to fit a wallpaper, and a slideshow.

### Notes

- **Shortcuts.** Windows keeps Win+arrows, Win+A, Win+U, Win+P and Win+Plus for itself, whatever the shell is. It does something with all but the arrows. Ours need Alt as well: Win+Alt+arrows moves windows. Win+Ctrl+arrows, which did that before, now changes the desktop as in Windows.
- **Notifications of apps.** Without explorer.exe nobody shows them, but Windows still writes them into `wpndatabase.db`. The bar reads it (read only) when the log `PushNotification-Platform/Operational` says that one was delivered. The file itself reports changes only much later. A click opens the app, not the exact place in it.
- **Virtual desktops** hide windows. Their list is in `%LOCALAPPDATA%\rs-shell\hidden-windows`; a new bar, the end of the old one, and the way back to explorer.exe all show them again.
- **Clipboard history** is off until switched on, and skips what password managers mark.
- **Kind of network** (public, private) goes through WMI. Written into the registry it has no effect, and `INetwork::SetCategory` said yes and changed nothing.

## Not possible, or not there

- PIN, face and fingerprint can only be set up while explorer.exe is the shell. Existing ones keep working.
- Joining the Insider program, the Game Bar itself, voice typing (Win+H), casting (Win+K).
- Real-time protection of Defender is only shown: Windows lets no other program switch it.
- Some rare switches of the Narrator are only in its own window.
- Badges, progress and preview buttons that programs put on their taskbar button.

## Measured in the VM on 2026-12-25, in shell mode, after all the tests below

| | Working set | Private | Processor in 8 s |
|---|---|---|---|
| rs-bar | 13.5 MB | 7.9 MB | 0 ms |
| rs-desktop | 3.1 MB | 5.9 MB | 0 ms |
| rs-shell-boot | 9.9 MB | 1.7 MB | 0 ms |
| Together | 26.5 MB | 15.5 MB | 0 ms |

Directly after opening many cards the bar takes about 24 MB. It gives that back 15 seconds after the last card has closed.

## Tried in the VM, and not

Tried by hand: notifications of a tray icon and of an app, clipboard history, emoji, screenshot of a part, layouts, two desktops, killing the bar while windows were hidden, quick settings, night light, grayscale, hiding by itself, dark mode, desktop icons, folders in Start, wallpaper fit, a second clock, search for settings; with administrator rights: DNS there and back, public and private, metered.

Every page is opened by a test on a real computer, which only reads. Not changed by any test: Wi-Fi, Bluetooth, hotspot, VPN, proxy, printers, brightness, HDR, several screens, power, accounts, uninstalling, updates, resets, removing keyboards, privacy permissions, slideshow, media keys, drives.
