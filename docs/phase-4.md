# Phase 4: liquid glass, movement and rs-tasks

## Try it

Beside explorer.exe, on any computer. Ctrl+Alt+Shift+Backspace brings the Windows taskbar back.

```powershell
D:\WinnyRust\target\release\rs-shell-boot.exe --dry-run
```

The task manager alone:

```powershell
D:\WinnyRust\target\release\rs-tasks.exe
```

## Glass

Every window is a layered window that `rs-ui` draws with the CPU, including round corners, rim and shadow. `backdrop.rs` holds what lies behind: the screen at the moment a card opens, or the blurred wallpaper for the bar and ordinary windows. `liquid.rs` bends it at the rim, adds light from the top left, and tints it more over bright pictures so that text stays readable. Glass over the wallpaper does not show other windows behind it.

With "Transparency effects" switched off in Windows, the glass is opaque.

## Movement

`motion.rs` has springs. A view asks for one by name while it draws (`p.spring(...)`), and frames follow only until every spring has settled; then the timer stops. "Animation effects" in Windows switches all of it off.

## rs-tasks

It has the pages of the Windows Task Manager, with the same columns and names.

| Page | Shows |
|---|---|
| Processes | Programs in Apps, Background and Windows processes: PID, status, CPU, memory, disk, network, GPU, GPU engine, power. Service hosts are named after their services |
| Performance | Processor (also every core, kernel times), memory with its composition, each disk, each network adapter, each graphics card with its engines, memory and temperature; the hardware behind it |
| App history | Processor time, network and disk by program |
| Startup apps | A switch for each, publisher, impact, BIOS time. Packaged apps too |
| Users | Who is signed in, and their processes |
| Details | 36 columns to choose from |
| Services | Start, stop, restart, and the way to the process |
| Settings | Start page, speed, always on top, hide when minimized |

Right-click a column title to choose columns; drag titles to move them and their right edges to change the width. Right-click a line for everything else: priority, affinity, efficiency mode, wait chain, memory dump, search online.

| Key | Does |
|---|---|
| Win+Esc | Opens it, in shell mode. Ctrl+Shift+Esc opens the one of Windows: that key belongs to winlogon |
| Letters, arrows, Delete | Search, choose, end the task |
| Ctrl+Tab, Ctrl+N, F5 | Next page, run new task, refresh |

What differs from the one of Windows:

- **App history** is our own record in `%LOCALAPPDATA%\rs-shell\cache\tasks-history.bin`, since Windows keeps its own to itself. The counters of Windows start with each process, so only a process that began and ended while rs-tasks was closed is missed.
- **Power usage** is an estimate from processor, graphics card and disk. Windows publishes no number.
- **Startup impact** is "Not measured" without administrator rights, because only administrators may read what Windows recorded.
- Processes Windows cannot live without cannot be ended. Services, other people's processes and startup programs for all users need "Restart as administrator" in the ... menu.
- Not there: a summary view of the charts, messages to other users, NPU charts.

It measures once a second, or as set, and not at all while minimized. Real disk use, per process, comes from fields that follow each process in `NtQuerySystemInformation`; network use from `NtQueryInformationProcess` 114. Neither is documented by Microsoft.

## Measured on 2026-12-25

| | Working set | Private | Processor |
|---|---|---|---|
| Bar and supervisor, right after starting | 36 MB | 9 MB | 0 when idle |
| rs-tasks, only while open | 54 MB | 28 MB | 1 to 2 % of one core; 0 minimized |
| rs-files, only while open | 40 MB | 17 MB | 0 when idle |

`cargo test --release -p rs-tasks -- --ignored --nocapture frame_times` prints what a frame costs: 1.2 to 2.6 ms.
