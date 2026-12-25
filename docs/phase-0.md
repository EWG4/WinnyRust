# rs-shell: Phase 0 design

Status: approved 2026-12-24. Phase 1 is described in [phase-1.md](phase-1.md); where the two differ, phase-1.md and the code are right.

How each claim is supported:

- **[checked]** I measured it or read it in the binaries on this machine (Windows 11 26H2, build 26300.10251, RTX 2060).
- **[source]** Backed by the linked source.
- **[test]** Expected from general Windows knowledge, not confirmed. It has a VM test in Phase 2.

The targets are 23H2 and 24H2 but this machine runs 26H2, so everything marked [checked] still needs one confirmation in the VM.

## 0. Where I recommend departing from the spec

| Spec | Recommendation | Why |
|---|---|---|
| `IniFileMapping` must change for the HKCU shell to work | Don't touch it | `userinit.exe` reads `HKCU\...\Winlogon\Shell` directly, then falls back to HKLM. See 1.1 |
| `eframe`, `wgpu` or `glow` | `egui` core, CPU rasterizer, GDI blit, our own Win32 window | The GPU backends use 126-174 MB per process. See 2.1 |
| `rs-launcher` always running | Start it on the hotkey, exit when dismissed | Four resident processes already total about 41 MB before any features. See 2.2 |
| Kill-on-close job | Same, plus `SILENT_BREAKAWAY_OK` | Otherwise every app started from the launcher dies when the shell does. See 3.4 |
| The message loop prevents a black screen | Also signal `ShellDesktopSwitchEvent` | The desktop switch waits for that event, not for a message loop. See 1.2 |
| Fullscreen games "never" pay DWM cost | Goal: the bar never causes it | We can hide our windows. We can't control how a game presents its frames |

## 1. Compatibility without explorer.exe

### 1.1 How Windows picks the shell

**[checked]** Disassembly of `userinit.exe`:

- It calls `RegGetValueW` on `HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon\Shell`, and on failure the same path in HKLM. It has no INI-file calls.
- It also reads `HKCU\...\Policies\System\Shell`, the "Custom User Interface" policy. The installer must detect that value, because it may take priority over ours.
- This machine has the stock mapping, `SYS:Microsoft\Windows NT\CurrentVersion\Winlogon`.

**[source]** Cairo Shell sets a per-user shell by writing only the HKCU value ([EnvironmentHelper.cs](https://github.com/cairoshell/ManagedShell/blob/master/src/ManagedShell.Common/Helpers/EnvironmentHelper.cs)).

So `--install-hkcu` needs no administrator rights and affects one account. Changing `IniFileMapping` would need elevation and would affect every account. `--install-hkcu` will report a non-stock mapping but not change it. If the 23H2/24H2 VM test disproves this, I'll add the mapping as a separate, explicit, elevated flag.

**A trap this creates [checked]:** `explorer.exe` decides whether it is the shell from the **HKLM** value only, and that still says `explorer.exe`. Running it with no arguments under rs-shell may therefore start a full taskbar and desktop.

- Always pass a folder argument. Cairo does the same.
- The upside: `--panic` can bring the real shell back simply by starting `explorer.exe`.

### 1.2 Logon handshake

- **[checked]** `userinit.exe` signals the desktop switch itself unless the shell is registered under `Winlogon\ShellPrograms` with `HandlesShellDesktopSwitchEvent`. An unregistered shell should not hang at Welcome.
- **[source]** Cairo also opens and sets `ShellDesktopSwitchEvent` itself ([ShellHelper.cs](https://github.com/cairoshell/ManagedShell/blob/master/src/ManagedShell.Common/Helpers/ShellHelper.cs)). `rs-shell-boot` will do the same once its message loop runs. It is harmless if already set.

### 1.3 Matrix

Severity: **Broken** = no practical fix. **Degraded** = partial. **OK** = works or fully replaced.

| Area | Without explorer.exe | What rs-shell does | Result |
|---|---|---|---|
| **`IFileDialog`** | Runs inside the calling app, so Open/Save should work. Shell extensions and cloud-file status may misbehave **[test]** | Nothing needed. Test Win32, Office-style and Chromium apps | OK |
| **Opening folders** | Works, but starts an `explorer.exe` process (this machine's uses 351 MB) and can trigger the 1.1 trap | Always pass a path. Let the user configure another file manager | Degraded |
| **UWP apps, `ms-settings:`** | UWP activation depends on the immersive shell that explorer hosts. One guide states that under a plain custom shell "basically all UWP apps cannot run" ([source](https://github.com/a-l-r1/proj.run-uwp-apps-with-windows-custom-shell)). Expect Settings, Store and Calculator to fail | No fix from user code. Offer classic tools (`control.exe`, `ncpa.cpl`, `mmsys.cpl`, `devmgmt.msc`) and a one-click return to explorer. The launcher hides or marks UWP entries | **Broken** |
| **WinUI 3 desktop apps** | Ordinary Win32 processes with their own windows. Most should run; notifications and some activation paths may not **[test]** | Launch through `shell:AppsFolder\<AUMID>`. Report launch errors instead of hiding them | Degraded |
| **Microsoft's supported route** | Shell Launcher v2 keeps UWP working by hosting the custom shell in `CustomShellHost.exe`. Its docs list Enterprise, Education and IoT Enterprise, not Pro ([source](https://learn.microsoft.com/en-us/windows/configuration/shell-launcher/)) | Out of scope, but it is the only supported answer if UWP becomes a must | n/a |
| **Tray icons** | `Shell_NotifyIcon` sends `WM_COPYDATA` to a `Shell_TrayWnd` window. With none, the call fails and close-to-tray apps can become unreachable | Until Phase 3, the bar also lists windows that were hidden after being seen. Phase 3 adds a real receiver, then broadcasts `TaskbarCreated` so apps re-register | Degraded, OK in Phase 3 |
| **Tray icons, dry run** | explorer already owns `Shell_TrayWnd` | Never create ours in dry run; it would steal explorer's icons. Tray is testable only in the VM | n/a |
| **Alt+Tab** | The modern switcher is hosted by explorer, not by `dwm.exe`. Windows is expected to fall back to the old icon-grid switcher **[test]** | Nothing in the core path. If the fallback is missing, use `RegisterHotKey(MOD_ALT, VK_TAB)`, never a low-level hook | Degraded |
| **Win+V** | Expected not to open: the hotkey and panel belong to shell components **[test]** | Plain copy and paste is unaffected. History is out of scope | **Broken** |
| **Win+Shift+S** | The hotkey is expected to be dead, and Snipping Tool is a packaged app **[test]** | PrintScreen to clipboard should still work **[test]**. Optional later: our own region capture bound to the same keys | Degraded |
| **Toast notifications** | The guide above reports they don't work even under Shell Launcher | None planned. Discord, Outlook and others lose Windows toasts | **Broken** |
| **Start, Search, Widgets, Win+Tab, virtual desktops, Snap layouts** | Gone | The launcher replaces Start and Search. The rest is out of scope | **Broken** |
| **Lone Windows key** | Does nothing | Detecting a lone Win tap needs a low-level hook, which the spec rules out. Use Alt+Space | Broken by choice |
| **Volume keys and overlay** | The shell normally handles these, so the keys may do nothing **[test]** | The bar registers the `VK_VOLUME_*` hotkeys and uses WASAPI (Phase 3) | OK in Phase 3 |
| **Wi-Fi, Bluetooth, VPN flyouts** | Gone, and Settings is broken too | `ncpa.cpl` or `netsh wlan` for saved networks. **On a laptop this is a real daily-driver blocker** | Degraded |
| **Emoji panel, touch keyboard, CJK input UI** | At risk: uses `TextInputHost` **[test]** | None planned. Test if you need an IME | Unknown |
| **DPI** | Handled per process by Windows, so explorer's absence changes nothing | Per-Monitor v2, plus `WM_DPICHANGED` and `WM_DISPLAYCHANGE` | OK |
| **Work area** | `SHAppBarMessage` is served by explorer's tray window, so it fails without explorer. `SPI_SETWORKAREA` outlives the process that set it, so a crashed bar leaves a dead strip | One owner per mode: AppBar in dry run, `SPI_SETWORKAREA` in shell mode, never both. The bar reports the original rect to boot **before** changing it, and boot restores it if the bar dies | OK |
| **Startup apps** | Nothing runs them: Run, RunOnce, Startup folders, packaged startup tasks | Phase 2 runs Run keys and Startup folders, and honors `StartupApproved` so apps disabled in Task Manager stay off. Packaged tasks are not covered | Degraded |
| **Ctrl+Alt+Del, Win+L, Task Manager, UAC** | Independent of explorer **[test]** | Nothing. These are the main recovery path | OK |

**Bottom line:** good for a gaming or Win32-only setup. Not a full replacement for anyone who relies on Settings, Store apps, toasts or Wi-Fi switching.

### 1.4 Progman and WorkerW

Recommendation: **do not** register windows with those class names.

- Helps: only tools that search for `Progman`/`WorkerW` to draw behind icons, such as Wallpaper Engine.
- Hurts: those tools send undocumented messages and assume explorer's child-window layout, so a lookalike makes them fail in stranger ways. In dry run it would also confuse apps looking for the real one.
- Instead, `rs-desktop` calls `SetShellWindow` in shell mode only, so `GetShellWindow()` returns a valid window. Cairo does this too. The function is undocumented, so failure is logged and tolerated.

### 1.5 VM recovery ladder

Take a VirtualBox snapshot first. It is the only recovery that always works.

1. **Ctrl+Alt+Shift+Backspace**: built-in panic. A game can suppress hotkeys while focused, so it isn't guaranteed.
2. **Ctrl+Shift+Esc** > Run new task > `explorer.exe`. If the keys don't reach the VM, use VirtualBox's Input > Keyboard > Insert Ctrl-Alt-Del.
3. Run new task, then sign out:

   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File C:\vm-rollback.ps1 -Action Restore
   ```

4. **Safe Mode with Command Prompt**, then the same command. Use this variant, not plain Safe Mode: it starts `cmd.exe` through `SafeBoot\AlternateShell` **[checked]**, while plain Safe Mode can still start the custom shell **[test]**.
5. **Offline from WinRE's command prompt**, which may not have PowerShell. Drive letters can differ there, so find the Windows drive first:

   ```bat
   reg load HKLM\OffUser C:\Users\<name>\NTUSER.DAT
   reg delete "HKLM\OffUser\Software\Microsoft\Windows NT\CurrentVersion\Winlogon" /v Shell /f
   reg unload HKLM\OffUser
   ```

6. Restore the snapshot.

## 2. Dependencies

### 2.1 Renderer: measured

Same egui content (six buttons and a clock), 1920x40 window, one repaint per second, release build, sampled after 5 s **[checked]**:

| Build | Working set | Private WS | Commit | Dedicated VRAM | Threads |
|---|---:|---:|---:|---:|---:|
| Bare Win32 window, no egui | 7.6 MB | 0.8 MB | 1.1 MB | 0 | 4 |
| **egui + CPU rasterizer + GDI** | **13.1 MB** | **2.0 MB** | **2.5 MB** | **0** | **4** |
| eframe + glow | 125.6 MB | 85.4 MB | 110.6 MB | 6 MB | 13 |
| eframe + wgpu, DX12 | 173.5 MB | 113.9 MB | 316 MB | 173 MB | 18 |
| eframe + wgpu, Vulkan | 163.7 MB | 92.7 MB | 339 MB | 212 MB | 29 |

- A CPU frame took about 0.6 ms (2.2 ms for the first), or roughly 0.06% of one core at one frame per second.
- One GPU-backed window breaks the 40 MB budget on its own. Most of that is presumably the graphics driver loaded into each process, so our code can't trim it. Other vendors will differ.
- The CPU path also avoids depending on OpenGL inside VirtualBox, and keeps us out of the GPU while games run.

Costs of this choice:

- We write the Win32-to-egui input translation and the rasterizer. `egui_software_backend` 0.0.3 exists but targets egui 0.34 and pulls in winit, so I'd write our own.
- No screen-reader support (AccessKit) unless we wire it up later.
- Not suited to animation or large, constantly repainting windows. We have neither.
- Window titles in CJK or emoji need a fallback system font. It will be loaded only when such a title appears, and will cost memory then.

### 2.2 Memory budget

Adding up measured baselines:

| Set | Working set sum |
|---|---:|
| boot 7.6 + desktop 7.6 + bar 13.1 | 28.3 MB |
| the same plus a resident launcher 13.1 | 41.4 MB, over budget before any features |

With an on-demand launcher there are about 12 MB left for real features. That is achievable, not guaranteed. Summing working sets also counts shared Windows DLL pages once per process, so tests will report private working set too.

On-demand launcher, design for Phase 3 (target: under about 30 ms from hotkey to first frame):

- **Cache:** `%LOCALAPPDATA%\rs-shell\cache\apps.bin`, one `postcard` file with a format version. Per app: name, launch target, arguments, source path. No icons in the first version. A few hundred entries is tens of kilobytes, so reading it should take well under a millisecond.
- **Startup order:** create the window, read the cache, paint. Never touch the Start Menu or `PATH` before the first frame.
- **Refresh:** afterwards, on a background thread, compare the modification times of the Start Menu folders and `PATH` directories with those in the cache. Rescan only what changed, write to a temporary file and rename it, and update the open list.
- **Missing, corrupt or old cache:** show an empty list with "indexing", then fill it. Never an error.
- **What the 30 ms depends on:** process creation, not our code. In Phase 1 the bar needs about 10 ms from its first log line to ready when warm, but the first start of a freshly built binary took about 300 ms, probably antivirus scanning. If real use shows such spikes, `launcher.resident = true` is the fallback.

The wallpaper is decoded, painted once and freed. Holding a decoded 4K bitmap would cost 32 MB. Repaints decode it again, which should be rare because DWM keeps the window's contents.

### 2.3 `windows`, not `windows-sys`

`windows` 0.101, everywhere. We need COM for WASAPI volume, `IShellLinkW` shortcuts and WIC image decoding. `windows-sys` has no COM interfaces, so we would hand-write vtables, which is the unsafe code most worth avoiding. `windows` also returns `Result` from fallible calls. The cost is longer compile times. Handles are wrapped in our own RAII types.

Left out on purpose: `eframe`, `winit`, `wgpu`, `glow`, `image` (WIC instead), `lnk` (`IShellLinkW` instead), `tokio` (four pipe clients at most).

### 2.4 Manifests

These pass `cargo check` with Rust 1.100, with the key Win32 APIs of each crate imported to prove the feature lists. 123 packages in the Windows graph.

**`Cargo.toml`**

```toml
[workspace]
resolver = "3"
members = ["crates/*"]

[workspace.package]
version = "0.1.0"
edition = "2024"
rust-version = "1.95"
publish = false

[workspace.dependencies]
rs-ipc = { path = "crates/rs-ipc" }
windows = "0.101"
egui = { version = "0.38.1", default-features = false }
serde = { version = "1", features = ["derive"] }
toml = "1"
postcard = { version = "1", features = ["use-std"] }
thiserror = "2"
anyhow = "1"
tracing = "0.1"
tracing-subscriber = { version = "0.3", default-features = false, features = ["fmt", "std"] }
tracing-appender = "0.2"
nucleo-matcher = "0.3"

[workspace.lints.rust]
unsafe_op_in_unsafe_fn = "deny"

[workspace.lints.clippy]
undocumented_unsafe_blocks = "deny"
unwrap_used = "deny"
expect_used = "deny"

[profile.release]
opt-level = "s"
lto = "fat"
codegen-units = 1
panic = "abort"
strip = "symbols"
```

**`crates/rs-ipc/Cargo.toml`** (dependencies)

```toml
[dependencies]
serde.workspace = true
toml.workspace = true
postcard.workspace = true
thiserror.workspace = true
tracing.workspace = true
tracing-subscriber.workspace = true
tracing-appender.workspace = true

[dependencies.windows]
workspace = true
features = [
    "Win32_Foundation",
    "Win32_Security_Authorization",
    "Win32_Storage_FileSystem",
    "Win32_System_IO",
    "Win32_System_Pipes",
    "Win32_System_RemoteDesktop",
    "Win32_System_Threading",
]
```

**`crates/rs-shell-boot/Cargo.toml`** (dependencies)

```toml
[dependencies]
rs-ipc.workspace = true
anyhow.workspace = true
tracing.workspace = true

[dependencies.windows]
workspace = true
features = [
    "Win32_Foundation",
    "Win32_Security",
    "Win32_System_JobObjects",
    "Win32_System_LibraryLoader",
    "Win32_System_Registry",
    "Win32_System_Threading",
    "Win32_UI_Input_KeyboardAndMouse",
    "Win32_UI_Shell",
    "Win32_UI_WindowsAndMessaging",
]
```

**`crates/rs-desktop/Cargo.toml`** (dependencies)

```toml
[dependencies]
rs-ipc.workspace = true
anyhow.workspace = true
tracing.workspace = true

[dependencies.windows]
workspace = true
features = [
    "Win32_Foundation",
    "Win32_Graphics_Gdi",
    "Win32_Graphics_Imaging",
    "Win32_System_Com",
    "Win32_System_LibraryLoader",
    "Win32_UI_HiDpi",
    "Win32_UI_WindowsAndMessaging",
]
```

**`crates/rs-bar/Cargo.toml`** (dependencies)

```toml
[dependencies]
rs-ipc.workspace = true
anyhow.workspace = true
tracing.workspace = true
egui.workspace = true

[dependencies.windows]
workspace = true
features = [
    "Win32_Foundation",
    "Win32_Graphics_Dwm",
    "Win32_Graphics_Gdi",
    "Win32_Media_Audio_Endpoints",
    "Win32_Security",
    "Win32_System_Com",
    "Win32_System_DataExchange",
    "Win32_System_LibraryLoader",
    "Win32_System_Shutdown",
    "Win32_System_SystemInformation",
    "Win32_System_Threading",
    "Win32_UI_Accessibility",
    "Win32_UI_HiDpi",
    "Win32_UI_Input_KeyboardAndMouse",
    "Win32_UI_Shell",
    "Win32_UI_WindowsAndMessaging",
]
```

**`crates/rs-launcher/Cargo.toml`** (dependencies)

```toml
[dependencies]
rs-ipc.workspace = true
anyhow.workspace = true
tracing.workspace = true
egui.workspace = true
nucleo-matcher.workspace = true

[dependencies.windows]
workspace = true
features = [
    "Win32_Foundation",
    "Win32_Graphics_Gdi",
    "Win32_Storage_FileSystem",
    "Win32_System_Com",
    "Win32_System_LibraryLoader",
    "Win32_System_Registry",
    "Win32_System_Threading",
    "Win32_UI_HiDpi",
    "Win32_UI_Input_KeyboardAndMouse",
    "Win32_UI_Shell",
    "Win32_UI_WindowsAndMessaging",
]
```

`panic = "abort"` skips `Drop`, so cleanup after a crash is boot's job, not the crashing process's. `unwrap_used` and `expect_used` are denied by lint.

## 3. IPC and threads

### 3.1 Topology

A star: every component talks only to `rs-shell-boot`. The bar asks boot to toggle the launcher, never the launcher itself. With no peer-to-peer links there are no wait cycles.

Pipe rules:

- Name: `\\.\pipe\rs-shell-ipc-<session id>`, plus `-dev` in dry run. The spec's fixed name would collide between signed-in users, because pipe names are machine-wide.
- Access limited to the current user, `PIPE_REJECT_REMOTE_CLIENTS`, and `FILE_FLAG_FIRST_PIPE_INSTANCE` so another process can't claim the name first.
- Boot compares each client's real PID (`GetNamedPipeClientProcessId`) with the children it started.
- Message mode, one `postcard` message per write, 16 KB limit.
- `FILE_FLAG_OVERLAPPED` is mandatory. On a synchronous pipe handle a pending read blocks writes, which is a classic deadlock.
- No message can run an arbitrary command or path.

### 3.2 Messages

See [`protocol.rs`](../crates/rs-ipc/src/protocol.rs). It holds only what exists today; `Desktop` and `Launcher` are added in their phases, with a protocol version bump.

### 3.3 Threads

| Process | Thread | Job |
|---|---|---|
| boot | Main | Win32 message loop, Alt+Space, supervisor state, timers |
| boot | Panic | Its own `RegisterHotKey` and `GetMessageW` loop. Works even if the main or IPC threads hang |
| boot | IPC | Overlapped I/O for all clients |
| boot | Child waits | Threadpool waits on process handles: instant crash detection, no polling |
| bar | UI | The window, egui, `SetWinEventHook` callbacks, clock timer |
| bar | IPC | Overlapped I/O, forwards to the UI thread |
| bar | Worker | Anything another app can stall: window icons, process names |
| bar | Tray (Phase 3) | Owns `Shell_TrayWnd`. Apps block in `SendMessage` until it replies, so it only copies data and returns |
| desktop | UI + IPC | Same pattern |
| launcher | UI + IPC + indexer | Same pattern |

There is **no separate egui thread**. The Win32 window and egui share one thread, which removes that whole class of deadlock.

Rules that keep it safe:

1. Other threads reach the UI only by pushing to a queue and calling `PostMessageW(WM_APP_WAKE)`. Never `SendMessage`.
2. egui runs only inside `WM_PAINT`. Everything else marks state dirty and calls `InvalidateRect`, so idle means zero frames.
3. No `RefCell` borrow or lock is held across a call that can pump messages (`TrackPopupMenuEx`, `DestroyWindow`, COM). UI clicks become commands that run after the frame ends.
4. Other apps' windows are touched only through calls that can't block on them: `PostMessageW(WM_CLOSE)`, `ShowWindowAsync`, and `SendMessageTimeoutW` on the worker.
5. WinEvent callbacks only record the window handle. A burst becomes one refresh.

Two additions to the event list in the spec:

- `EVENT_OBJECT_CLOAKED` and `EVENT_OBJECT_UNCLOAKED`. Without them a window that changes cloak state would go stale until another event.
- `EVENT_OBJECT_LOCATIONCHANGE`, needed to notice a game going borderless without a focus change. Systemwide it is a flood, so it is hooked only for the foreground process and moved on each focus change.

### 3.4 Supervision

- **Job object:** `KILL_ON_JOB_CLOSE | SILENT_BREAKAWAY_OK | BREAKAWAY_OK`. Children join at creation through `PROC_THREAD_ATTRIBUTE_JOB_LIST`, so there is no gap.
  - `ShellExecuteExW` cannot pass `CREATE_BREAKAWAY_FROM_JOB`. `SILENT_BREAKAWAY_OK` makes that unnecessary: anything a member starts is outside the job, whichever API started it.
  - So `rs-launcher` can stay in the job and use `ShellExecuteExW` normally, which keeps elevation prompts, file associations and app execution aliases working. Resolving `.lnk` files by hand would lose those.
  - `BREAKAWAY_OK` lets code that does pass the flag succeed.
  - Proven by the test `apps_started_by_a_component_survive_the_job`, which starts real processes both ways and closes the job.
- **Crash:** restart after 0.25, 0.5, 1, 2, 4 s. More than 5 crashes in 30 s is a loop. Bar loop: panic back to explorer. Desktop or launcher loop: disable that component and keep going.
- **Hang:** a ping every 10 s, answered from the UI thread. Three misses count as a crash.
- **Panic order:** restore registry, ask children to quit (500 ms), terminate the job, restore work areas, start `explorer.exe`, exit.
- **Dry run panic:** no registry writes, and explorer is not started if it is already the shell.
- **If boot itself dies:** its children die too, leaving an empty desktop. Winlogon's `AutoRestartShell` may restart it **[test]**; until that is proven, Ctrl+Shift+Esc is the recovery.

## 4. Rollback script

[`scripts/vm-rollback.ps1`](../scripts/vm-rollback.ps1). Copy it to the VM desktop and to `C:\`.

| Action | Effect |
|---|---|
| `Status` (default) | Read-only report |
| `Backup` | Writes a JSON record next to the script |
| `Restore` | Restores stock values, stops rs-shell, starts explorer. Supports `-WhatIf` |

- Restore writes known stock values instead of replaying the backup, so a bad or missing backup can't block recovery.
- It targets the signed-in user, even when elevated with a different administrator account.
- When elevated it won't start explorer, because that desktop would run as administrator. It tells you to sign out instead.

Tested here against a throwaway registry tree. **Not tested:** the process-stopping and explorer-starting steps, and the elevated HKLM writes. Run those once in the VM before relying on them.

## 5. Must be proven in the VM

1. The HKCU-only shell starts at logon on 23H2 and 24H2.
2. No delay at the Welcome screen.
3. `explorer.exe <folder>` opens a folder without starting a second taskbar.
4. Alt+Tab, PrintScreen and the volume keys without explorer.
5. What happens when `rs-shell-boot` is killed.
6. Every step of the recovery ladder, before anything else is tested.
