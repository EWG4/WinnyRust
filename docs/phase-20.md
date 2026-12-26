# Phase 20: previews at full size, dragging, updates

- **Previews.** The pointer on the small picture above the taskbar shows the window at its real place
  (`rs-bar/src/peek.rs`). DWM draws it into a window without a surface.
- **Dragging.** Our windows drew their glass and content again for every step, because the wallpaper shines
  through. Now Windows moves the finished picture, and the glass is drawn once at the end. In the VM, 2.5 seconds
  of fast dragging took 2328 ms of processor time in Files before and 141 ms after. The window follows the pointer
  as closely as one of Windows (Character Map) does. Large pieces of glass are drawn by several threads.
- **Updates.** `rs-shell-boot --update` fetches the newest release and checks it; the next start installs it.
  Tried in the VM from a version called 0.0.9 to the real 0.1.0. The check is only as good as the GitHub account:
  the package and its SHA-256 come from the same place, and nothing is signed.
