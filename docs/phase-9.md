# Phase 9: designs, colors, a bar on every side, solid icons

## Two designs

`[ui] design` is `"soft"` (new, the default) or `"glass"` (Liquid Glass, as before).

- Soft: one calm color per surface, a fine line around it, small corners. No light effects.
- Everything is drawn through the same few functions of `rs-ui` (`Painter::card`, `raised`, `well`,
  `glass`, `knob`, `switch`), so no window knows which design is on.
- `liquid::render` draws a soft surface when the glass has a `border`.

## Colors

- 11 palettes: `graphite` (gray on black, the default), `steel` (black on gray), `silver`, `dark`,
  `light`, `windows` (follows the mode of Windows), `midnight`, `forest`, `plum`, `sand`, `clear`.
- Each of 12 colors can be replaced: accent, background, surface, field, popup, bar, text,
  highlight, border, danger, attention, good. Also `opacity` and `roundness`.
- Settings > Personalization > Design and colors shows them as small windows, and has a picker.
  What one picks is seen in all our windows at once.
- Text that could not be read on its background becomes black or white instead.
- `theme::announce` posts a registered message to all windows; each of ours reads the settings
  again. Our windows with administrator rights do not get it from a program without them, and show
  the new colors when they are opened again.

Not covered: the pictures behind films, photos and the card table, sticky notes, the colored
squares of the settings pages and the lines of Task Manager keep their own colors.

## The bar on every side

`[bar] edge` is `"bottom"`, `"top"`, `"left"` or `"right"`; also in the menu of the bar and in the
settings. At a side the clock has several lines and no year. Cards, menus, previews and Start open
away from the bar.

## Icons

`crates/rs-ui/examples/icons.rs` describes 17 small things with distance functions and renders them
with light, shadows and reflections. The pictures lie in `crates/rs-ui/icons` and are part of the
programs. To change one: edit it, then

```powershell
cargo run --release -p rs-ui --example icons calculator
```

## Tried in the VM on 2026-12-25

- Both designs and several palettes switched while windows were open; a color for the bar dragged
  in the picker and taken back with Cancel.
- The bar at all four sides, floating at all of them and full width at the left, right and top;
  Start, notifications, a preview and the menu of the bar opening next to it; hiding by itself at
  the left; a maximized browser following every move.
- Two mistakes found and corrected: a bar that was replaced gave back the space the new one had
  just reserved, and maximized windows did not always follow.
- Working set after a fresh start: 38.6 MB together, 0 ms of processor time in 8 seconds. After
  changes of the look the programs give back what they no longer need.
- 308 tests pass, clippy has nothing to say.

Not tried: several monitors with a bar at the side, scaling other than 100% in the VM (the layout
is tested at 100 to 200%), dragging files and icons on a bar at the side, our own Task Manager in
the new design outside of its test pictures.
