# WinnyRust

[![Discord](https://img.shields.io/badge/Discord-Join%20the%20server-5865F2?logo=discord&logoColor=white)](https://discord.gg/6N9pTzVzKz)

A desktop shell for Windows 11, written in Rust. It takes the place of `explorer.exe`: taskbar, Start and
search, desktop, file manager, settings and task manager.

[![The video: one search in File Explorer and in WinnyRust, colors, copying](docs/video/preview.gif)](https://youtu.be/3009jpNMNmc)

**[Watch the whole video on YouTube](https://youtu.be/3009jpNMNmc)** (1 minute, with sound). [How the times were measured](docs/phase-21.md).

![The desktop](docs/images/desktop.png)

- Draws on the processor. No video memory of its own, no web views, no .NET.
- About 30 MB of private memory without open windows.
- Injects nothing into other programs. No drivers, no low-level keyboard or mouse hooks.
- Every color can be changed. The pictures show one set of them.

> **Early and personal software.** It replaces a central part of Windows. Try it in a virtual machine first.

**[Install](#install)** · **[Releases](https://github.com/EWG4/WinnyRust/releases)** · **[Discord](https://discord.gg/6N9pTzVzKz)**

## Taskbar

Pinned and running programs, tray, language, notifications and clock. At any edge of the screen, floating or
as wide as the screen.

![Taskbar](docs/images/taskbar.png)

| Quick settings | Sound for each program | Calendar |
|---|---|---|
| ![Quick settings](docs/images/quick-settings.png) | ![Volume mixer](docs/images/sound.png) | ![Calendar](docs/images/calendar.png) |

**Spaces** (Win+Y) open all programs of a task again, each in its place. Minimized windows flow into their button,
shrink as in Windows, or just go.

## Desktop

- **App folders:** drop one icon onto another, as on a phone. No file is moved.
- **Shelf:** drag files to the side of the screen, and out again when you have found the right folder.

Each of these has a switch in Settings > WinnyRust.

## The solar system

Win+Shift+E, or by itself when you leave the computer. Planets, moons and stars in 3D, with the clock above them.
The planets, our Moon and the space station are where they really are right now. Click one and fly there.

**Earth mode** flies along the blue line, over real mountains, seas, cities at night and, if you allow it, the clouds of these
days from a NASA satellite. All of it is drawn by the processor alone.

![Earth mode](docs/images/earth-mode.jpg)

| All of it | Saturn |
|---|---|
| ![The solar system](docs/images/solar-system.jpg) | ![Saturn](docs/images/saturn.jpg) |

| The Earth, with day and night of this moment | The space station |
|---|---|
| ![Earth](docs/images/earth.jpg) | ![Space station](docs/images/station.jpg) |

## Start and search

| Start | Search for apps, files and settings |
|---|---|
| ![Start](docs/images/start.png) | ![Search](docs/images/search.png) |

| Win+R, always as administrator | Win+. |
|---|---|
| ![Run](docs/images/run.png) | ![Emoji](docs/images/emoji.png) |

## Files

Tabs, recent files and favorites, preview, and its own engines for searching and copying:

| | File Explorer | WinnyRust |
|---|---|---|
| Find "trip" on all of `C:`, in a virtual machine, until the files are in the window | 42 s | 0.3 s |
| Copy 5,000 small files, Ryzen 9 with NVMe | 28 s | 1.0 s |

[How this was measured](docs/phase-21.md). One large file takes as long as with Windows.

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

## Rusty Player

Plays music and films. A 1440p film with 60 pictures a second takes about 80 MB of memory, a song about 20 MB.

![Rusty Player](docs/images/rusty-player.png)

## Apps of Windows

Store apps such as Xbox, Photos and the Microsoft Store work without `explorer.exe`, through
`ShellAppRuntime.exe`. That is a part of Windows 11 that Microsoft does not document. It starts with the first
app that needs it.

## Install

For Windows 11 x64. No administrator rights needed.

1. Download **[WinnyRust-Setup.exe](https://github.com/EWG4/WinnyRust/releases/latest/download/WinnyRust-Setup.exe)**
   and open it.
2. Choose whether it starts with Windows, whether you want the solar system, and whether it starts right away.
3. **Install**.

It takes the place of `explorer.exe` at once. Folder windows close, everything else stays open. If you did not
start it right away: **Start > Start WinnyRust**.

The programs are new and not signed, so SmartScreen stops the download with "Windows protected your PC". Whether
to run it anyway (**More info**) is your decision. GitHub builds it from this source code, and its
SHA-256 is on the [release page](https://github.com/EWG4/WinnyRust/releases/latest). You can also
[build it yourself](#build).

**Update:** by itself. Twice a day rs-shell asks GitHub for a newer version, checks its SHA-256, and uses it after
the next start. It sends nothing about you. Settings > Windows Update has a button to do it now and a switch to
turn it off. Version 0.1.0 cannot do this yet; there, repeat the steps once.

### Make it your shell

The first switch in the installer, or later Settings > WinnyRust > **Start with Windows**. It counts from the next
sign-in on. Only your user is affected.

### Go back

Ctrl+Alt+Shift+Backspace brings `explorer.exe` back at once and undoes the step above.

### Uninstall

Settings > Apps > Installed apps > WinnyRust. Your settings stay in `%LOCALAPPDATA%\rs-shell`; delete that
folder if you do not want them any more.

## Build

Rust 1.95 or newer and the Visual C++ build tools.

```powershell
cargo build --release
powershell -NoProfile -File scripts\package.ps1
```

The programs are then in `dist\rs-shell`. `rs-shell-boot.exe --help` lists what they can do.

## Programs

| | |
|---|---|
| `rs-shell-boot` | Starts everything, watches it, and brings `explorer.exe` back if it has to |
| `rs-bar` | Taskbar and its cards, notifications, sounds, Alt+Tab, clipboard, screenshots |
| `rs-launcher` | Start, search and Win+R |
| `rs-desktop` | Wallpaper and icons |
| `rs-files`, `rs-settings`, `rs-tasks` | Files, settings, task manager |
| `rs-apps` | Rusty Player |
| `rs-orbit` | The solar system |
| `rs-setup` | The installer, one file with all the others in it |

## Good to know

- Questions, ideas or something broken? Come to the [Discord server](https://discord.gg/6N9pTzVzKz) or open an [issue](https://github.com/EWG4/WinnyRust/issues).
- Only tested on Windows 11, build 26300.
- Whether the anti-cheat of a game accepts another shell is up to that game.
- `docs/` tells how it was made, phase by phase. `archive/` has programs that are not part of it any more.
- The wallpaper and the icons of other programs in the pictures belong to their owners.

## License

[MIT](LICENSE). Not part of it: the wallpaper and the icons of other programs in the pictures, and the music in the
video ("Future Tech Industrial" by GenZBeats, Pixabay Content License). The maps of the
planets are from NASA and [Solar System Scope](https://www.solarsystemscope.com/textures/) (CC BY 4.0):
[all sources](crates/rs-orbit/assets/SOURCES.md).
