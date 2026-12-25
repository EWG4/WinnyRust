# Phase 2: rs-shell as the real shell, in a VM

Do not do this on your main computer first. `--install-hkcu` refuses to run outside a virtual machine unless you add `--not-a-vm`.

## 1. Prepare

On your computer:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package.ps1
```

In the Windows 11 VM:

1. Copy `dist\rs-shell` to `C:\rs-shell`. Use a local folder, not the VirtualBox shared folder: that is not there yet at sign-in. Nothing else has to be installed.
2. Copy `C:\rs-shell\vm-rollback.ps1` to `C:\` as well.
3. Shut the VM down and take a **snapshot**. This is the recovery that always works.

## 2. Beside explorer.exe first

```powershell
C:\rs-shell\rs-shell-boot.exe --dry-run
```

Check the bar and the launcher, then stop it with Ctrl+Alt+Shift+Backspace.

See what would start at sign-in. Nothing is started:

```powershell
C:\rs-shell\rs-shell-boot.exe --list-autorun | Out-Host
```

## 3. Practice the way back before you need it

1. Open Task Manager with Ctrl+Shift+Esc. If your computer catches the keys, use VirtualBox's menu Input > Keyboard > Insert Ctrl-Alt-Del.
2. Choose Run new task, type `cmd`, and make sure it opens.

## 4. Install and sign in

```powershell
C:\rs-shell\rs-shell-boot.exe --install-hkcu | Out-Host
```

It writes only `HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon\Shell`, after saving the previous value to `%LOCALAPPDATA%\rs-shell\backup`. Sign out and in again.

| Check | Expected |
|---|---|
| Sign-in | Wallpaper and bar within a few seconds, no black screen |
| Task Manager > Details | No `explorer.exe` |
| Maximize a window | It ends at the bar |
| Windows key, Alt+Space, Start | Open the launcher |
| Tray | Icons of programs that started at sign-in, such as VirtualBox Guest Additions |
| Startup programs | The ones marked `on` above, once each |
| End `rs-bar.exe` in Task Manager | The bar is back in under a second; programs keep running |
| Resize the VM window | Wallpaper and bar follow |
| A second monitor (VirtualBox: Settings > Display) | A bar on each, wallpaper on both |
| Ctrl+Alt+Shift+Backspace | The Windows desktop returns, now and at the next sign-in |

The logs in `%LOCALAPPDATA%\rs-shell\logs` should contain `work area set`, with a `work` that ends at the bar.

Expected not to work without explorer.exe: Settings, UWP apps, notifications, Win+V. See [phase-0.md](phase-0.md), section 1.3.

## 5. If something goes wrong

Try these in order:

1. Ctrl+Alt+Shift+Backspace.
2. Ctrl+Shift+Esc > Run new task > `C:\rs-shell\rs-shell-boot.exe --restore`
3. Run new task, then sign out:

   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File C:\vm-rollback.ps1 -Action Restore
   ```

4. Safe Mode with Command Prompt, then the same command.
5. Offline from the recovery environment: [phase-0.md](phase-0.md), section 1.5.
6. The snapshot.

To start rs-shell without the startup programs, for example while looking for a problem, end it, then use Run new task > `C:\rs-shell\rs-shell-boot.exe --skip-autorun`.

## How it works

- **Desktop:** `rs-desktop` decodes the wallpaper with Windows' codecs directly at the size of each monitor, paints it once and frees it. It runs only in shell mode. `[desktop]` in config.toml can set `wallpaper` and `color`.
- **Work area:** the bar sets it with `SPI_SETWORKAREA` and tells the supervisor first, which undoes it if the bar dies. While explorer.exe runs in the same session it reverts foreign changes within 100 ms, so this can only be judged in the VM.
- **Tray:** the same `Shell_TrayWnd` receiver as in the dry run, without passing messages on. `TaskbarCreated` is broadcast once it exists.
- **Startup programs:** `Run` keys (64 and 32 bit), `RunOnce` of the user, and both Startup folders. Programs turned off in Task Manager stay off. They run once per sign-in, are not in the job, and so survive a crash of rs-shell. Not covered: `RunOnce` of the machine and startup tasks of packaged apps.
- **C runtime:** linked statically, because a fresh Windows has no `VCRUNTIME140.dll`.
