# Phase 17: Store apps without explorer.exe

Windows 11 has `ShellAppRuntime.exe`, a program by Microsoft that shows the windows of Store apps (UWP)
without explorer.exe. It is not documented. Other shells use it as well, such as rustyfiles and
LitestepTNG. Nothing is injected or changed. This replaces what phase 15 says about it.

## How it works (`rs-ui/src/host.rs`)

- It starts with the first app that needs it, not at sign-in: `shell::launch` asks Windows whether an app,
  a file or an address belongs to a Store app. It stays until the user signs out.
- It gives up if any window is the shell window. rs-desktop registers a small hidden window for that
  (`Placeholder`) and destroys it when asked.
- The supervisor starts it in its job (`Request::HostStoreApps`). Windows only starts a crashed shell
  again when the owner of the shell window is gone, so both have to end together.
- It would start the startup programs again. Two volatile keys in `SessionInfo` prevent that.
- It opens the Start menu of Windows with the Windows key. While it runs, the supervisor sends a key that
  no keyboard has (0xE8) when the Windows key goes down. No keyboard hook.
- New windows of such apps are brought to the front, since Windows leaves them behind.
- Before explorer.exe takes over, it is ended (`end_app_host`).

## What changed for the user

- "Microsoft Store" and all other Store apps are in Start and open. Our own Store stays.
- Apps of Windows that we replaced (calculator, photos, ...) still open ours.
- "Windows Explorer" in the quick settings stays as a way out, and for Windows 10.

## Measured in the VM

Private memory: rs-shell 17 MB, parts of Windows 115 MB once a Store app was opened.

## Known

- Some apps may have a white background instead of a transparent one (seen by rustyfiles, not here).
- With an elevated window in front, the Windows key may open the Start menu of Windows as well: Windows
  does not accept keys from us then. Not tried.
- Not tried: signing in to Xbox, installing a game, a fresh sign-in with this version.

## Taskbar icons

All icons are trimmed of their empty border (`Image::trimmed`), so they look equally large. Under the
pointer they stay inside their circle, and so does the mark below them.

342 tests.
