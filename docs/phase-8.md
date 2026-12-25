# Phase 8: programs of our own, and what the taskbar still lacked

Apps of Windows of the UWP kind show no window without explorer.exe. `rs-apps.exe` has a program for each of them. Nothing here uses code of Windows.

## rs-apps

One file (2.4 MB), fourteen programs: `rs-apps calculator`. Everywhere else in rs-shell they are called `rs-apps:calculator`: in Start, in pins, in Run. The table is in `rs-ui/src/programs.rs`; the icons are drawn, not stored. Opening the original (from Start, a link such as `calculator:`, or a file that belongs to it) leads to ours, but only while explorer.exe is not the shell.

| | What it does | Module |
|---|---|---|
| Calculator | standard, scientific, programmer, curves, 12 kinds of units, currencies, dates | `calculator/` |
| Clock | alarms, timer, stopwatch, 44 cities, focus sessions | `clock.rs` |
| Sticky Notes | seven colors, windows of their own, always on top | `notes.rs` |
| To Do | My Day, lists, steps, reminders, repeating | `todo.rs` |
| Sound Recorder | WAV into Documents, cutting | `recorder.rs` |
| Camera | pictures and films with sound (H.264) | `camera.rs` |
| Media Player | library, queue, films, media keys, buttons on the taskbar | `player.rs`, `media.rs` |
| Photos | gallery, zoom, turning, cropping, colors, moving GIFs | `photos.rs` |
| Weather | open-meteo.com, for the cities one has chosen | `weather.rs` |
| News | RSS and Atom feeds | `news.rs` |
| Store | winget: search, install, update, remove | `store.rs` |
| Solitaire | Klondike, one or three cards | `solitaire.rs` |
| Voice Typing | the recognizer in Windows, without the internet (Win+H) | `voice.rs` |
| Widgets | weather, tasks, alarm, calendar, news (Win+W, or the button) | `widgets.rs` |

What they keep is in `%LOCALAPPDATA%\rs-shell\apps`. Films are decoded and scaled by the processor, so no graphics memory is used.

**Alarms** ring when the clock is closed: `alarms.toml` says when, rs-bar waits for the moment and starts `rs-apps clock --ring`. Not while the computer is off or asleep; what is less than an hour late rings after waking up.

**The internet** is asked only by programs that need it, and only when they are open: weather (coordinates of the chosen city), currencies, news, and winget. The widgets ask for weather and news.

## The taskbar

- **Progress, badges and preview buttons** (`marks.rs`). `ITaskbarList3` in a program looks for the property `TaskbandHWND` of the window `Shell_TrayWnd` and sends it messages. Ours is that window.
- **Files dragged onto the bar** (`dragover.rs`): resting on a button brings its window up; dropped on a button they open with that program; a program dropped beside the buttons is pinned.
- Menus of tray icons close when one clicks elsewhere. Our window goes to the front first, because only then can it pass that right on.
- Windows with higher rights, such as the question of Windows for permission, can be restored from the bar.

## The rest

- **Details pane in Files**: pages of a PDF, and the words of Word, Excel, PowerPoint, RTF and OpenDocument files (`peek.rs`).
- **Search** asks the index of Windows first, which also knows what is written inside files (`rs-system/src/search.rs`). Where that service is off, it looks through the folders by name as before.
- **Screen readers** (`rs-ui/src/reader.rs`): every text and button of every window can be read and pressed through UI Automation. Nothing is noted until one asks.
- Removing Store apps, the mobile hotspot and the picture of the lock screen now wait on a thread of their own. They could have hung before.

## Tried in the VM on 2026-12-25, in shell mode

Progress, badge and buttons with `examples/taskprobe.rs` and with our player; dragging a file onto a button; the calculator with curves and currencies; tasks; notes; a timer that rang with the clock closed; pictures; music; a recording; weather; news; installing and removing 7-Zip through the store; turning and saving a picture; a small film, also on the whole screen; solitaire; widgets; search inside a document; a PDF in the details; reading and pressing the calculator through UI Automation.

## Not tried, and limits

- **Camera**: the VM has none. A test writes a film with sound the same way and plays it again.
- **Voice typing** opened and listened, but nobody has spoken to it. It knows only languages whose recognizer Windows has; Arabic is not one of them.
- The film was one of our own, two seconds long. Other formats, long films and 4K were not tried.
- Word, Excel and PowerPoint files in the details pane: only RTF was tried.
- To Do reminders, updating programs in the store, and cutting a recording were not tried by hand.
- Narrator itself was not listened to.
- Photos of Windows opens pictures by itself, also without explorer.exe, and stays the default. Ours is in Start.
- Not there: tabs of one program as separate previews, cut-out previews, Game Bar, casting (Win+K), PIN setup, joining Insider. "View security dashboard" in the menu of the shield opens nothing; the page is in our settings.

## Measured in the VM on 2026-12-25, in shell mode, after all of this

| | Working set | Private | Processor in 8 s |
|---|---|---|---|
| rs-bar | 16.3 MB | 9.2 MB | 0 ms |
| rs-desktop | 9.0 MB | 5.6 MB | 0 ms |
| rs-shell-boot | 10.0 MB | 1.8 MB | 0 ms |
| Together | 35.3 MB | 16.6 MB | 0 ms |

The small programs only cost memory while they are open. 300 tests pass; clippy has nothing to say.
