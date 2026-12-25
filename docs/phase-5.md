# Phase 5: complete file manager, desktop icons, Alt+Tab

## Folders open in rs-files

Whatever rs-shell starts is checked first (`rs-ui/src/redirect.rs`). Folders, shortcuts to folders, `explorer.exe` with a folder, Administrative Tools, Control Panel and Network open in rs-files.

Folders that **other programs** open still go to File Explorer, unless "Open folders of other programs here" is switched on in the ... menu. That adds keys with the verb `openinrsfiles` under `HKCU\Software\Classes`; switching it off removes them. **Switch it off before deleting rs-shell**: `vm-rollback.ps1` does not touch these keys.

The list of Control Panel opens in rs-files, but Windows draws the pages behind it in a window of its own.

## rs-files

- **Views**: Details, List, Tiles, and three sizes of icons. Each folder remembers its view, sorting and grouping. Column titles can be chosen and resized.
- **Places**: shell folders such as Windows Tools and Network, and archives, which open like folders.
- **Tabs**: drag to reorder, right-click for a menu, reopen closed ones.
- **Files**: undo and redo, rename many at once, create shortcuts, new files from the templates of installed programs, copy or move to a folder, eject and format drives.
- **Details**: properties, the beginning of text files, the size of folders.

| Key | Does |
|---|---|
| Ctrl+T, Ctrl+W, Ctrl+Shift+T | New tab, close, reopen |
| Ctrl+Tab, Ctrl+N | Next tab, new window |
| Ctrl+Shift+1 to 7 | View |
| Ctrl+Z, Ctrl+Y | Undo, redo |
| Ctrl+Shift+N, Ctrl+Shift+C | New folder, copy the path |
| Ctrl+H | Hidden files |
| Ctrl+L, F4 or Alt+D; Tab | Address; complete it |
| Ctrl+F, Ctrl+E or F3 | Search |
| F2, Delete, Shift+Delete, Alt+Enter | Rename, recycle, delete for good, properties |

Words in the search box can be mixed with conditions:

| Condition | Finds |
|---|---|
| `kind:image` | Also `video`, `music`, `document`, `program`, `folder` |
| `ext:pdf` | Files with this ending |
| `size:>10mb`, `size:<1mb` | Larger, smaller |
| `date:week` | Changed since then; also `today`, `month`, `year` |
| `content:some words` | Text files up to 8 MB with these words inside. Has to come last |

## Desktop icons

`rs-desktop` shows both desktop folders (the user's and the public one) and the Recycle Bin. Icons can be selected, dragged to another place, dropped on folders and windows, renamed, sorted and shown in other sizes. Places are kept in `%LOCALAPPDATA%\rs-shell\cache\desktop.bin`.

An icon that is dragged across a window and back to the desktop only changes its place. It does not move the file from the public desktop to the user's.

## Alt+Tab

Alt+Tab, Alt+Shift+Tab and Win+Tab show live pictures of the open windows. Letting go of Alt goes to the chosen window; a quick tap goes to the previous one. They are ordinary hot keys, without a keyboard hook, and belong to us only in shell mode.

## Measured in the VM on 2026-12-25, in shell mode

| | Working set | Private | Processor in 8 s |
|---|---|---|---|
| rs-bar | 16.2 MB | 7.8 MB | 0 ms |
| rs-desktop | 2.7 MB | 6.1 MB | 0 ms |
| rs-shell-boot | 9.7 MB | 1.6 MB | 0 ms |
| Together | 28.6 MB | 15.5 MB | 0 ms |

## Not tried on real hardware or in the VM

Archives in the VM (only in tests on the development computer), phones, network computers, ejecting and formatting drives, two monitors.
