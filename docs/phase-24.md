# Phase 24: the solar system, and who has a file open

## The solar system (`rs-orbit.exe`)

A page over the whole screen for a computer that rests. Win+Shift+E, the menu of the desktop, or by itself after some
minutes. A program of its own: when it is closed, nothing of it is left in memory.

**What is real.** Directions, phases, tilts, day and night, the stars, the Moon, sunrise and the place of the space
station. Planets use the approximate elements of JPL (tested against the solstice of 2026), the Moon the largest terms
of Meeus, the station its published orbit with the pull of the flattened Earth. The moons of other planets move at the
right speed, but start at a rough place.

**What is not.** Distances and sizes. At the real scale there would be nothing to see but dots. Distances from the Sun
follow a table of steps with logarithms in between (`scene::squeezed`), moons are larger than they are.

Time is not real either: planets turn visibly, some turns in an hour. Only the Earth keeps its true speed,
because day and night on it are those of this moment. In Earth mode the eye flies about three times as fast as the space
station.

**Drawing.** No graphics card, no video memory. The picture is made row by row on up to eight threads (`draw.rs`). A row
is made of numbers in linear light, so glow, air and shadows add up; only the finished row becomes pixels, with a fine
grain so that dark areas have no edges. Each globe is one ray per pixel against a ball, eight pixels at a time with the
instructions that every 64-bit processor has (`lanes.rs`), in the directions of the globe itself (`globe.rs`):

- *Ground*: hills are lit by measured heights on the Earth, the Moon and Mars. Elsewhere the light of the map stands in
  for them. Closer than the map allows, chance adds stones and streaks instead of visible pixels.
- *Air* (`air.rs`): how light is scattered on its way is worked out once at the start, for every height of the Sun and
  every angle of the eye, and then only looked up. The blue line, the red at sunset and the haze at the edge come from
  that, not from a color somebody has chosen.
- *Clouds* have a lit side, a shadow on the ground, and let the ground through where they are thin.
- *Water* mirrors the sky at the edge and the Sun where waves are steep enough. Wind makes parts of it rough.
- *Night*: cities, moonlight as strong as the phase of the Moon says, lightning, northern lights, and the thin green
  layer that glows by itself. The eye gets used to the dark, so there is more to see above the night side.
- *Others*: winds on Jupiter, Saturn and Neptune, shadows of their moons, rings that let light through, and a Sun that
  boils. Its colors are those of pictures through a filter; to the eye it would only be white.

**The space station** (`station.rs`, `hull.rs`) is the model that NASA itself uses, with 180,000 triangles and its real
textures. Each point of the picture first gets the nearest triangle, two by two for a pixel, then each pixel the light:

- The Sun, with the shadows that the parts throw on each other. They are worked out again when the Sun has moved by a
  sixth of a degree, about every three seconds.
- The Earth from below, blue, only where nothing is in the way, and mirrored in what is shiny.
- Behind the Earth: the Moon as bright as its phase says, and five lamps for work outside. The real ones are only on when
  somebody works there.

The two joints of the truss and those of the eight wings turn as the real ones do, until the cells face the Sun. From
behind, the Sun shines through them. The radiators do not turn.

**Earth mode** (E, the first button, or as the start in the settings): along the blue line, with the clock above it. The
flight begins near the place of the user, with the light from the side, or at night toward the next morning.

**The clouds of these days** (`clouds.rs`). With "Allow", a picture of the whole Earth comes from NASA once a day, some
2 MB, taken the day before yesterday, because that is the last one that surely is complete. What is white in it and not
in the map of the ground is a cloud. The mirror image of the Sun on the sea is smooth and is taken out. In the polar
night there is no picture, and the clouds that come with the program stay. Snow counts as a cloud, which looks right.

**How long it takes.** 1920 x 1080, Ryzen 9, in milliseconds:

| | One thread | Eight threads |
|---|---|---|
| The whole system | 9 | 4 |
| The Moon, Mars | 12 | 3 |
| The Earth | 24 | 5.5 |
| Saturn, Jupiter | 20 to 23 | 4 to 5 |
| Earth mode | 50 | 10 |
| The space station, with the Earth behind it | 120 | 21 |

What helped the most: instructions for eight numbers instead of loops, maps with one number per channel and a copy in
every size, four corners of a map with one check, numbers next to zero that are taken for zero, and not drawing a Sun
that is beside the picture.

**How often.** While something flies, up to 90 frames a second. What moves by itself gets as many as the motion needs, less
than a pixel at a time, and never more than a quarter of the time of a slow computer. After two minutes without anybody
everything moves at less than half the speed, with fewer frames. With a battery or few processors it comes to rest after
90 seconds and is drawn once a second. When the screen is off or locked, nothing is drawn. If a frame takes too long, the
picture gets coarser instead of slower.

**Maps.** 22 MB inside the program, see `crates/rs-orbit/assets/SOURCES.md`. Only small ones are loaded at first. The
large map of a planet is read while the eye flies there, and given back afterwards. The largest size of the Earth, 8192 x
4096, is only read from nearby.

**Measured** on that computer (24 threads) at 1920 x 1080, share of the whole processor:

| | Memory | Processor |
|---|---|---|
| The whole system | 31 MB | 1 % |
| A planet | up to 76 MB | 3 % |
| Earth mode | 140 MB | 3 % |
| Earth mode after two minutes without anybody | 140 MB | 1.3 % |
| The space station | 218 MB | 3 % |
| Closed | 0 | 0 |

**The Internet** is only used after "Allow" or the switch in the settings. open-meteo.com gets the place, rounded to
0.1 degrees. celestrak.org gives the orbit of the station and gibs.earthdata.nasa.gov the picture with the clouds, each at
most once in 20 hours. Both get nothing about the user. The place is a city in the time zone, because the country that
Windows is set to is often wrong.

**Notifications.** The taskbar sends the icons of those who have written with `WM_COPYDATA`. No names, no texts, and no
small pictures of screenshots.

**By itself.** The taskbar asks how long nobody has touched the computer, with one timer for the time that is left. Not
while a program needs the screen (`SystemExecutionState`), a game fills it, or it is locked.

## Who has a file open (`rs-files/src/holders.rs`)

Before files are moved, renamed or deleted, each is opened once with the right to delete it, which changes nothing. If
that fails because it is in use, and still does 270 ms later, the Restart Manager of Windows says by whom, and a menu
offers to close that program and go on. Programs with windows are asked to close, so they can ask about unsaved work.
Those without are ended, and the menu says so. "Who has it open?" in the menu of a file only answers.

Tested with a second program that holds a file in a folder below. Folders that are only the current folder of a program
have no entry in the Restart Manager; there, Windows shows its own message as before.

## Who uses the network

Task Manager had it for every program already. The card of the network on the taskbar now leads there, sorted by it.
