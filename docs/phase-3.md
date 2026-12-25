# Phase 3: the Fluent look, daily-driver controls and rs-files

## Try it

Beside explorer.exe, on any computer:

```powershell
D:\WinnyRust\target\release\rs-shell-boot.exe --dry-run
```

Back to the Windows taskbar: Ctrl+Alt+Shift+Backspace. The file manager alone:

```powershell
D:\WinnyRust\target\release\rs-files.exe
```

In the VM, follow [phase-2.md](phase-2.md). `dist\rs-shell` holds everything, including a `config.toml` with every setting commented out. It takes effect as `%LOCALAPPDATA%\rs-shell\config.toml`; "Edit settings" in the taskbar's right-click menu creates and opens it.

## How it is drawn

See [phase-4.md](phase-4.md): the DWM glass of this phase was replaced by our own.

`RS_PICTURES=<folder> cargo test -p rs-bar -- --ignored pictures` (also `rs-launcher`, `rs-files`) writes pictures of every view without showing a window.

## Keys

| Key | Does |
|---|---|
| Alt+Space, Windows key | Start. The Windows key only in shell mode |
| Win+E, Win+R or S, Win+D or M, Win+N, Win+X, Win+1 to 9 | Files, Start, desktop, calendar, tools, programs. Shell mode |
| Ctrl+Win+arrows | Halves, maximize, restore or minimize. Shell mode; Windows keeps Win+arrows and Win+A for itself |
| Wheel, middle click on the speaker | Volume, mute |
| In Start: `>ipconfig` | Runs in a console that stays open |

rs-files uses the keys of File Explorer, plus Ctrl+T, Ctrl+W and Ctrl+Tab for tabs, Ctrl+Z to undo, Ctrl+H for hidden files and Ctrl+wheel for the view.

## Without explorer.exe

UWP apps (Calculator, Settings, Store) show no window, so Start leaves them out in shell mode. Packaged programs such as Notepad, Paint and Terminal are started from their own files. Notifications and Win+V are missing.

## Measured on 2026-12-25

| | Working set | Private |
|---|---|---|
| Shell mode in the VM: supervisor, desktop and bar | 18.7 MB | 8.7 MB |
| Start, only while open | 32 MB | 9 MB |
| rs-files, only while open | 29 MB | 9 MB |

Idle CPU 0, VRAM 0. Start is visible 24 to 26 ms after its process begins (warm cache). The working set is trimmed once, 15 seconds after the bar starts, and never again.
