# Phase 21: fast search, fast copying

## Search

- **All names at once.** The names of all files lie in one piece of memory and are searched 32 signs at a time by
  up to 12 threads (`rs-system/src/names.rs`), instead of folder by folder. 2.6 million names take about 2 ms;
  it was 28 ms before.
- **Nobody waits for the drives.** The answer comes from what is known. What has changed since is read by other
  threads and added when it is there, and writing the file down is left to `rs-launcher --names`. The first search
  could wait 13 seconds for a sleeping drive before.
- **Everything is found.** `WinSxS`, `DriverStore` and `servicing` are no longer left out. Files with names from an
  older version are still used until all drives have been read again.

`cargo run --release -p rs-system --example searchspeed` compares with what comes with Windows. In the VM (3
processors, 79 GB drive, index and Defender on), "trip" in all of `C:`, 17 files for everybody:

| | First | All |
| --- | --- | --- |
| Engine behind the search box of File Explorer | 0.3 s | 49.3 s, 50.8 s, 49.3 s |
| `dir /s` | | 7.3 s |
| Ours, with loading the names and catching up | 0.008 s | 0.012 s |

In the windows themselves, from the last key until the files can be seen: File Explorer 41.6, 43.3 and 58 seconds (it
shows the four files that do not belong to Windows, and "Working on it" until then), ours 0.3 seconds or less.
Our window shows files of people before those of programs, and keeps the results of the word before until there are
new ones.

The index of Windows is fast as well, but by default it only knows the folders of the user and finds none of these
files. Ours is one of names only: it does not know what is written in a file, for which the index of Windows is
asked too.

## Copying

- Folders are read and made by several threads, and threads begin in different folders, because Windows makes files
  in the same folder one after the other.
- From drives with moving parts, files are first read in the order in which they lie on the disk.
- Paths may be longer than 260 letters. Trees with links inside are still left to Windows.

`cargo run --release -p rs-files --example copyspeed` compares with the engine behind Ctrl+V in File Explorer. 5,000
files with 156 MB, not in memory before, Defender on, the middle of three rounds:

| | File Explorer | Ours |
| --- | --- | --- |
| Ryzen 9 5900X, NVMe | 28.4 s | 1.0 s |
| The VM | 16.7 s | 2.7 s |
| Hard disk with 5400 rpm (files per second) | 126 | 256 |

One large file takes as long as with Windows: there the drive is the limit.

## Installing

A virus scanner may hold a program for a moment after it was written. The installer and the updates wait for that now
(up to three seconds) instead of giving up.
