# Phase 1: supervisor and bar

## Build

```powershell
cargo build --release
```

```powershell
cargo clippy --workspace --all-targets -- -D warnings
```

```powershell
cargo test --workspace
```

`unwrap`, `expect` and `unsafe` without a `// SAFETY:` comment are lint errors.

## Crates

| Crate | Contents |
|---|---|
| `rs-ipc` | Config, file logging, pipe protocol, server and client |
| `rs-ui` | Win32 window host, input, CPU rasterizer, DIB section and `BitBlt`, memory-mapped fonts |
| `rs-shell-boot` | Job object, watchdog, panic hotkey, recovery, command line |
| `rs-launcher` | Start menu and search, started for each use |
| `rs-desktop` | Wallpaper, only in shell mode |
| `rs-bar` | Window list, clock, window actions, fullscreen yield, work area |

## Try it by hand

`rs-shell-boot` is a GUI program so that it never flashes a console at logon. PowerShell therefore doesn't wait for it; `| Out-Host` makes it wait and shows the output.

```powershell
.\target\release\rs-shell-boot.exe --dry-run
```

```powershell
.\target\release\rs-shell-boot.exe --status | Out-Host
```

```powershell
.\target\release\rs-shell-boot.exe --panic | Out-Host
```

The bar takes the place of the Windows taskbar and gives it back when it stops. If both rs-shell processes are killed by force, the Windows taskbar stays hidden or auto-hidden until you run `--panic`.

| On the bar | What it does |
|---|---|
| Program icon | Left click: open, focus or minimize; with several windows, show their previews. Rest the pointer on it for live previews. Middle click: new window. Right click: menu |
| Line below an icon | Blue: in front. Grey: running. Orange: wants attention |
| Start, or Alt+Space | Opens `rs-launcher`: search in the Start menu, packaged apps and `PATH` |
| Tray icons | Left, double and right click go to the program |
| Language | Switches the program you are typing in to the next keyboard layout |
| Network | Opens the network settings |

Pinned programs come from the Windows taskbar, in alphabetical order. Pinned Store apps are missing, because Windows stores them in an undocumented format.

Logs are in `%LOCALAPPDATA%\rs-shell\logs`. Optional settings go in `%LOCALAPPDATA%\rs-shell\config.toml`; apply them with `--reload`:

```toml
log_level = "info"      # error, warn, info, debug

[bar]
edge = "bottom"         # or "top"
replace_windows_taskbar = true
height = 48
all_monitors = true
show_seconds = false    # true: one wakeup a second instead of one a minute
```

## Automatic check

Covers RAM, VRAM, idle CPU, crash restart, fullscreen yield, panic hotkey and work-area restore. It takes about a minute, briefly shows a black window and presses the panic hotkey, so don't type while it runs. It refuses to start while a fullscreen app is in front.

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\verify-dry-run.ps1
```

This one also kills the bar until the supervisor gives up. It ends with a message box, which is expected:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\verify-dry-run.ps1 -CrashLoop
```

Then check by hand what a script can't judge: play a real game with the bar running, press Ctrl+Alt+Shift+Backspace yourself, and use the right-click menu.

## Known limits

- The Windows key still opens the Windows Start menu in a dry run, because explorer.exe owns it. In shell mode it opens the launcher.
- Volume and power menu are not implemented yet.
- Tray balloons (`NIF_INFO`) are passed on to explorer.exe, not shown by the bar.
- Other programs' AppBars may be placed wrongly while the bar owns the tray window.
- Running as the real shell: see [phase-2.md](phase-2.md).
