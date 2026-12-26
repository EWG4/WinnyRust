# Phase 22: double clicks, This PC, drives that sleep

- **Clicks.** The fixed places in the sidebar and on the home page open with one click. Drives, phones and recent files
  need two; one only marks them. The second click counts only on the same thing in the same folder, so that nothing
  below the pointer is opened by accident.
- **This PC.** A page with all drives, in the sidebar and at the start of every path on a disk.
- **Nobody waits for a drive.** The window looked for changes in a folder before it was shown, and all drives and
  folders were read by one thread. Now every drive is asked by a thread of its own, and the window comes first. In the
  VM, with a folder on a computer that does not answer: no window within 26 seconds before, 1.7 seconds now.
- **Updates.** Settings has a page for WinnyRust itself, with "Check for updates" and "Install now". It looks for a new
  version 30 seconds after the start and then every two hours, instead of after three minutes and twice a day.
- **Phones.** This PC and the sidebar show phones and cameras. Windows does not find the folders on them by their names
  again, so their ids are kept (`rs-ui/src/shell.rs`).
- **Startup.** Some programs keep numbers in `RunOnce`. What cannot be started there is only written to the log.
- **Icons at the start.** Asking Windows for the pictures of 60 shortcuts takes two seconds, and longer right after the
  computer was turned on. They are kept in `cache/desktop-icons.bin` (`rs-ui/src/kept.rs`), shown with the first frame
  and asked for again behind it. Small and medium icons are smaller.
- **Reading the names again.** When a journal has run over, a drive is read with the lowest priority for the drive, since
  the old names can be searched meanwhile.
- **Rusty Player.** The media player has a new name and a new look. Windows' media engine now only plays the sound. The
  pictures come from a source reader of our own (`rs-apps/src/film.rs`), whose decoder is asked for low latency and few
  threads. Before, it kept pictures for each of 24 processors: 371 MB for a 1440p film, now about 80 MB. After 20
  seconds of rest the decoder is given back. If a film comes out of order that way, it is opened again with more memory.
- **Lighter windows.** Each window kept three pictures of itself. The glass, and the glass with its panes, are now kept
  as runs of the same pixel (`rs-ui/src/packed.rs`). The frame itself is given back after two seconds without changes,
  and everything when the window is minimized. Every pixel is as before. Maximized on 1920x1080: Files 13 MB instead of
  35, Task Manager 28 instead of 43, Settings 8 instead of 30. Pictures of files make room for others.
