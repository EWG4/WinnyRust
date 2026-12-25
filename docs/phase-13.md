# Phase 13: a long list of wishes

- **Pictures of our programs** are flat now (`cargo run --release -p rs-ui --example icons`), the Start
  button is lit from above, and our parts without a window have a picture as well. Solitaire and
  Sticky Notes are gone.
- **Startup apps**: packaged apps have their own icon and name; what is left behind by removed apps
  is not listed.
- **Taskbar**: network, sound and battery are one button for the quick settings. From there an arrow
  leads to networks, and to sound with devices and the volume of each program. Addresses are only
  in the settings. No lock button. The calendar shows the time with seconds; the clock on the bar
  stays as it is set.
- **Start**: names of the power buttons stand above them.
- **Search window**: groups are framed and work without a search: all apps, all settings, recent files.
- **Settings**: what can be pressed is framed, a turning arc instead of "Working...", rows come in
  one after the other, also updates that were found.

## Finding files (`rs-system/src/names.rs`)

All names on all built-in drives are in `cache\names.idx`. Drives are read once, by
`rs-launcher --names` with low priority. After that the journal of NTFS tells which folders have
changed, without administrator rights. Measured on the user's computer, C: only: 1.26 million names,
12 s to read them once, 31 ms to load, 17-24 ms to catch up, 14-22 ms for a search. The file has 36 MB
and is in memory only while somebody searches. Drives without a journal (exFAT) are read again once a
day. What is written inside of files still needs the index of Windows, or `content:`.

## Copying and moving (`rs-files/src/transfer.rs`)

Eight threads for small files and two for large ones, one for drives with heads. Names that exist,
links, places for administrators and a full disk are left to Windows, which asks. Progress, pause and
stop are in the window; if it is closed, copying goes on. The original of a moved file goes only after
it was copied. In the VM, three rounds:

| | before | now | robocopy |
|---|---|---|---|
| 512 MB in one file | 265-459 MB/s | 290-668 MB/s | 290-480 MB/s |
| 1000 files of 16 KB | 146-430 files/s | 1374-1579 files/s | 1019-1134 files/s |

## Opening the file explorer

About 205 ms before, about 150 ms now in the VM: the softened wallpaper is kept in `cache\glass-*.bin`.
Programs are started on threads of their own, so a slow icon or a question of Windows no longer holds
up the next one.

323 tests pass; clippy has nothing to say. Tried in the VM. Not tried: Wi-Fi (the VM has none),
drives with heads, exFAT and network folders, moving between two drives, pausing and stopping a copy.
