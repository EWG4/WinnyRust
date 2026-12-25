# Phase 14: a window for commands (Win+R)

`rs-launcher --run` (`rs-launcher/src/run.rs`), also in the menu of the Start button.

- Former commands are those of Windows (`RunMRU`), read and written, unless "Show recently opened
  items" is off. The last one is in the box and selected.
- Suggestions while typing: former commands, programs in `PATH`, tools of Windows also by their name
  ("editor" finds `regedit`), and folders and files after a `\`. Not for `\\computer`, which may be slow.
- Tab completes, the arrow keys choose, Delete or the cross takes a former command off the list, Enter
  runs, Escape closes, and so does Win+R.
- Programs always get administrator rights, so Windows asks. Folders, documents, addresses and what
  opens in a program of ours do not.
- Knows `%NAME%`, `shell:` and `ms-settings:`. What cannot be found is said in the window, which stays.
- Commands start in the folder of the user.

328 tests pass. Tried in the VM: a program, `%appdata%`, a wrong name, administrator rights and
refusing them.

## Afterwards

- **Symbols** everywhere are thicker and have round ends (`Text::symbol`): drawn four times as large,
  widened by a disc, and made small again.
- **Start button**: more room between the panes. It keeps its shape and only gets brighter while Start
  is open.
- **Win+R and others while a program with administrator rights is in front** also opened Start, since
  Windows hides the state of the keys then. The bar now tells the supervisor about each shortcut
  (`Request::ShortcutUsed`); the Windows key alone opens Start a third of a second later there.
