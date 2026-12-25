# WinnyRust

A desktop shell for Windows 11, written in Rust. It takes the place of `explorer.exe`: taskbar, Start and
search, desktop, file manager, settings and task manager.

![The desktop](docs/images/desktop.png)

- Draws on the processor. No video memory of its own, no web views, no .NET.
- About 30 MB of private memory without open windows.
- Injects nothing into other programs. No drivers, no low-level keyboard or mouse hooks.
- Every color can be changed. The pictures show one set of them.

> **Early and personal software.** It replaces a central part of Windows. Try it in a virtual machine first.

## Taskbar

Pinned and running programs, tray, language, notifications and clock. At any edge of the screen, floating or
as wide as the screen.

![Taskbar](docs/images/taskbar.png)

| Quick settings | Sound for each program | Calendar |
|---|---|---|
| ![Quick settings](docs/images/quick-settings.png) | ![Volume mixer](docs/images/sound.png) | ![Calendar](docs/images/calendar.png) |

## Start and search

| Start | Search for apps, files and settings |
|---|---|
| ![Start](docs/images/start.png) | ![Search](docs/images/search.png) |

| Win+R, always as administrator | Win+. |
|---|---|
| ![Run](docs/images/run.png) | ![Emoji](docs/images/emoji.png) |

## Files

Tabs, recent files and favorites, search, preview, and its own engine for copying many files.

![File manager](docs/images/files.png)

## Settings

| System | Personalization |
|---|---|
| ![Settings](docs/images/settings.png) | ![Personalization](docs/images/personalization.png) |

## Task manager

| Processes | Performance |
|---|---|
| ![Processes](docs/images/task-manager.png) | ![Performance](docs/images/performance.png) |

## Windows

| Alt+Tab | Win+Z |
|---|---|
| ![Alt+Tab](docs/images/switcher.png) | ![Places for a window](docs/images/layouts.png) |

## Media player

![Media player](docs/images/media-player.png)

## Apps of Windows

Store apps such as Xbox, Photos and the Microsoft Store work without `explorer.exe`, through
`ShellAppRuntime.exe`. That is a part of Windows 11 that Microsoft does not document. It starts with the first
app that needs it.

## Build

Windows 11 x64, Rust 1.95 or newer, and the Visual C++ build tools.

```powershell
cargo build --release
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package.ps1
```

The programs are then in `dist\rs-shell`.

## Try it

```powershell
.\dist\rs-shell\rs-shell-boot.exe --dry-run
```

This runs the taskbar beside `explorer.exe` and changes nothing permanent. If `explorer.exe` ends meanwhile,
rs-shell takes over until the next sign-in.

`--install-hkcu` makes it the shell of the current user. It refuses outside of a virtual machine unless told
otherwise. `--help` lists everything else.

**To get back:** Ctrl+Alt+Shift+Backspace returns to `explorer.exe` at once. `rs-shell-boot.exe --restore` does
the same and removes the installation.

## Programs

| | |
|---|---|
| `rs-shell-boot` | Starts everything, watches it, and brings `explorer.exe` back if it has to |
| `rs-bar` | Taskbar and its cards, notifications, sounds, Alt+Tab, clipboard, screenshots |
| `rs-launcher` | Start, search and Win+R |
| `rs-desktop` | Wallpaper and icons |
| `rs-files`, `rs-settings`, `rs-tasks` | Files, settings, task manager |
| `rs-apps` | Media player |

## Good to know

- Only tested on Windows 11, build 26300.
- Whether the anti-cheat of a game accepts another shell is up to that game.
- `docs/` tells how it was made, phase by phase. `archive/` has programs that are not part of it any more.
- The wallpaper and the icons of other programs in the pictures belong to their owners.
