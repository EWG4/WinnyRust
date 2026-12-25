# Phase 12: less decoration

- **Buttons** with words are words and a symbol only, with nothing behind them: `Painter::plain`.
  They take the accent color under the pointer. Everywhere: Task Manager, settings, file explorer,
  search, cards of the taskbar, small programs. Keys of the calculator, switches, text boxes and
  marks of what is selected stay.
- **Symbols** are centered by what one sees of them (`Mask::center`), since some, such as the
  tachometer of Startup apps, are not in the middle of their own box. Words stand a little higher,
  so capital letters are level with the symbols and icons next to them.
- **Task Manager**
  - Gone: CPU, GPU, Memory, Disk and up time in the sidebar, the card behind the sidebar, colored
    boxes behind numbers, dots and symbols in the status column, switches in Startup apps (it says
    Enabled or Disabled; the buttons above and the menu change it), sliding of lines.
  - Performance: a color for each kind of device, straight lines on a flat area, no bars for each core below the CPU chart
    (right-click the chart for all processors). Memory composition is flat.
  - Settings are plain lines with fewer explanations.
  - Services have three sheets as their symbol (`ui/sign.rs`), in the accent color while they run.
- **Search**: no colored squares behind symbols.

All 320 tests pass; clippy has nothing to say. Tried in the VM.
