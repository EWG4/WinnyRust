# Phase 18: the programs of Windows

Since phase 17 the apps of Windows open without explorer.exe, so ours are gone: calculator, clock, to do,
sound recorder, camera, photos, weather, news, store, voice typing and widgets. Their code is in
`archive/apps-2026-12-26`.

- **Media Player** stays ours, and will be made anew. `rs-apps.exe` has only that now.
- Files, Task Manager, Settings, screenshots, clipboard and emoji are part of the shell and stay.
- What was pinned opens the app of Windows instead (`programs::successor`).
- **Photos** hides itself from the list of apps in newer versions. It is added to Start (`index.rs`).
- **Widgets**: the button on the bar and Win+W open the board of Windows (`ms-widgetboard:`).
- Every app that is opened by its id needs `ShellAppRuntime.exe`, not only UWP (`shell::needs`).
- Alarms are those of the clock of Windows. Alarms set in ours do not ring any more.
- **Win+H** (voice typing) does nothing: Windows does not show its own without explorer.exe.

Tried in the VM: calculator, Photos from Start and with a picture, widgets, a sound in our player.

293 tests; those of the removed programs went with them.

## When explorer.exe ends during a dry run

A dry run has no desktop of its own and leaves minimized windows to explorer.exe. When that ends and does
not come back within five seconds, the supervisor starts rs-shell as the whole shell
(`Shared::take_over`). Nothing is written to the registry, so the next sign-in is explorer.exe as before.
The extra folder window after going back to explorer.exe is closed.

## Task Manager

Everything right of the list of pages has larger and bolder letters (`rs-tasks/src/ui/letters.rs`), with rows,
cards and columns to match. The list of pages itself is as before.
