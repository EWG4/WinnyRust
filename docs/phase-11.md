# Phase 11: remarks after using it

- **Minimized windows** showed up as small boxes at the lower left. `ARW_HIDE` alone does not stop
  that: Windows also wants a window that stands for the taskbar (`SetTaskmanWindow`, undocumented
  like `SetShellWindow`). The bar now names itself, and puts away what was minimized while there
  was no bar, such as after a crash.
- **Settings**: the pages at the left have plain line icons like the rows, without colored tiles.
  The same in the search results.
- **Downloads** in the file explorer has a plain download sign in the sidebar, on its tab and on
  the home page. The other folders keep their pictures.
- **Card of the hidden tray icons**: smaller cells, icons (16 instead of 20) and footer. The arrow
  itself stays as it was.
- **PDF preview**: Windows multiplies the width by the scaling of the screen, so pages came with
  more pixels than needed. Noticed because a test failed on a scaled screen.

## Tried on 2026-12-25

- All tests pass; clippy has nothing to say. One test of the task manager failed once while
  everything ran at the same time, and then passed in four full runs. The cause was not found.
- In the VM: Notepad, Files and Settings were minimized before, during and after a change of the
  resolution, and are at -32000,-32000 each time, where Windows puts them with its own taskbar.
- Ctrl+Esc cannot open Start: Windows keeps it for itself. The Windows key does.

## Home page of the file explorer

- **Quick access**: the usual folders, those pinned to the sidebar, and up to four that are used
  most. **Recent**, **Favorites** (star, or the menu of a file) and **Shared** are lists below it.
- **Below Videos** in the sidebar: up to four files and folders that are used most. What is used now
  counts more than what was used long ago. A folder counts after four seconds in it.
- Kept in `cache\history.bin` (`rs-files/src/history.rs`), and nothing is kept if "Show recently
  opened items" is off in Windows.
- Windows writes its list of recent files only while explorer.exe runs, and `SHAddToRecentDocs` does
  nothing without it. `rs-ui/src/shell.rs` now writes the shortcuts, so Start shows them as well.
  Files opened inside another program (its own "Open" window) are not noticed.
- Shared shows the folders this computer shares and files opened from other computers. What others
  share through OneDrive needs a Microsoft account and is not there.

## Speed of copying

Copying uses the engine of Windows (`IFileOperation`), as File Explorer does.
`cargo run --release -p rs-files --example copyspeed` compares it with robocopy. In the VM, 3 rounds:

| | ours | robocopy |
|---|---|---|
| One file of 512 MB | 265-459 MB/s | 199-1131 MB/s |
| 1000 files of 16 KB | 146-430 files/s | 978-1179 files/s |
