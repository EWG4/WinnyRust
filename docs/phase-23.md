# Phase 23: app folders, spaces, the shelf, and windows that move

- **App folders** (`rs-desktop/src/folders.rs`, `panel.rs`). A folder only says which icons are shown together, in
  `app-folders.bin`. The files stay where they are. An icon has to rest on the picture of another one for 260 ms, or
  folders would be made by accident. The window of a folder exists only while it is open: 1.7 MB, on the screen after 10
  to 25 ms, and back to the same memory as before when it is closed.
- **Minimizing** (`rs-bar/src/genie.rs`, `rs-ui/src/flow.rs`). Without explorer.exe Windows asks the taskbar where a
  button is (`HSHELL_GETMINRECT`), but draws no movement, whatever the answer. It asks right *after* the window is gone.
  DWM keeps the picture of a minimized window. It is copied once, through a hidden window of ours, and every frame is
  drawn from that copy: 165 a second on a 165 Hz screen. Strips of a DWM thumbnail, as in 0.2.0, need 25 ms a frame.
  When a window comes back, the last frame stays until the window is there and then fades. If the bar minimizes or restores a window itself, the picture is there first; if the window does it, one or
  two frames are missing. A window without a title bar that fills its screen is left alone: that is a game.
- **Spaces** (`rs-bar/src/spaces.rs`). For each window the program, the title and the place, in `spaces.bin`. Windows
  that are open are found by program and title. For the others the program is started and its first new window is put in
  place, three times within two seconds, because many programs move their window after showing it. If that window closes
  again, it was a splash screen, and the next one counts.
- **Shelf** (`rs-desktop/src/shelf.rs`). The bar hears of every new window. One of the class `SysDragImage` is the picture
  below the pointer, and so the sign that something is dragged. The shelf holds paths, not copies, and forgets them when
  it is closed or the shell ends.
