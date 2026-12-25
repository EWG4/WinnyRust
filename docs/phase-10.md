# Phase 10: small gaps

Worked on while a game with an anti-cheat was running, so without the VM.

- **Hidden bars beside another screen**: a bar that hides used to slide onto the neighbour screen.
  Where there is one, it now gets thin instead, at once.
- **New colors in programs with administrator rights**: they accept the message from ours without
  them (`ChangeWindowMessageFilterEx`), so they no longer have to be opened again.
- **Office files in the details pane**: `rs-files/src/office.rs` reads Word, Excel, PowerPoint and
  OpenDocument files itself (zip, deflate and XML). The filters of Windows for them come with
  Office and did not work on the user's computer. Old `.doc`, `.xls` and `.ppt` still need them.
- **Dropping on a bar at the side**: a test now drops on every button at all four sides.

## Tried on 2026-12-25, after the game

- All 314 tests pass; clippy has nothing to say.
- In the VM, which has no Office: a Word, an Excel and a PowerPoint file made by a script show their
  words in the details pane. Files written by Office itself were not tried.
- Task Manager with administrator rights changed its colors with all the others.
- At the left: a program was dragged to another place, and a file was accepted over a button. It
  was not let go there.
- Working set 34.3 MB together, 0 ms of processor time in 8 seconds.

Still not tried: a hidden bar beside a real second screen. The VM has one; only a test covers it.
