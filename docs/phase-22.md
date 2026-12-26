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
