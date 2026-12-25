# Phase 15: heavier letters, and the Microsoft Store without explorer.exe

## Letters and symbols

- All text is heavier (`theme::SMALL` … `TITLE`), with weights between the named ones, which only
  the variable font of Windows 11 has (`Text::variable`). Without it the nearest named one is used.
- Letters keep their round shapes instead of being pulled onto the pixels.
- Secondary text is lighter in color, so it is easier to read.
- The clock is bold. Small arrows and crosses are thicker.
- Names on the desktop are bold with a soft dark glow (`Painter::glow_behind`) instead of a hard
  outline. Wrapped lines are centered.

## Microsoft Store and Xbox

Tried in the VM without explorer.exe:

- Packaged desktop programs such as Terminal open.
- (Solved since, see [phase-17.md](phase-17.md).) The apps "Microsoft Store" and "Xbox" do not. Their windows need the immersive shell of Windows,
  which only explorer.exe provides (`Class not registered`, 0x80040154). The Xbox app starts as a
  desktop program, but its window is of the same kind.
- `winget` with the source `msstore` works: searching, installing and removing. Our Store now asks
  it together with the source `winget`. Free apps only, there is no way to pay or sign in.
- An app from the Microsoft Store that is itself of that kind (UWP) installs, but shows no window.
- Opening Xbox says why it cannot open, and offers to switch to explorer.exe for a while.

How the Store looks now, and how switching works: [phase-16.md](phase-16.md).
