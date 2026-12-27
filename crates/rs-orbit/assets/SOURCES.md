# Where the pictures come from

All of them were made smaller, and the colors of some were changed.

| Files | Source | License |
|---|---|---|
| `earth.map`, `earth-small.jpg` | [Blue Marble: Next Generation](https://visibleearth.nasa.gov/collection/1484/blue-marble), July, NASA Earth Observatory | Public domain |
| `earth-relief.map` | Slopes from [ETOPO 2022](https://www.ncei.noaa.gov/products/etopo-global-relief-model), NOAA National Centers for Environmental Information | Public domain |
| `clouds.map` | One day of [NASA GIBS](https://www.earthdata.nasa.gov/engage/open-data-services-software/earthdata-developer-portal/gibs-api): VIIRS on NOAA-20, corrected reflectance, 22 September 2026. We acknowledge the use of imagery provided by services from NASA's Global Imagery Browse Services (GIBS), part of NASA's Earth Science Data and Information System (ESDIS) | Public domain |
| `night*.jpg` | [Black Marble 2016](https://earthobservatory.nasa.gov/features/NightLights), NASA Earth Observatory | Public domain |
| `moon-relief.map` | Slopes from the heights of [LOLA](https://pds-geosciences.wustl.edu/missions/lro/lola.htm), Lunar Reconnaissance Orbiter, NASA/PDS | Public domain |
| `mars-relief.map` | Slopes from the heights of [MOLA](https://pds-geosciences.wustl.edu/missions/mgs/mola.html), Mars Global Surveyor, NASA/PDS | Public domain |
| `station*.png`, `station-*.map` | [International Space Station (ISS) (D) (IGOAL)](https://github.com/nasa/NASA-3D-Resources), the model of NASA Johnson Space Center with its textures | Public domain |
| `sky.jpg` | [Deep Star Maps 2020](https://svs.gsfc.nasa.gov/4851), the Milky Way, NASA/Goddard Space Flight Center Scientific Visualization Studio. Gaia DR2: ESA/Gaia/DPAC | Public domain |
| `pluto`, `charon`, `phobos`, `deimos`, `io`, `europa`, `ganymede`, `callisto`, `mimas`, `enceladus`, `tethys`, `dione`, `rhea`, `iapetus`, `miranda`, `ariel`, `umbriel`, `titania`, `oberon`, `triton` | [NASA 3D Resources](https://github.com/nasa/NASA-3D-Resources) | Public domain |
| `sun`, `mercury`, `venus`, `moon`, `mars`, `jupiter`, `saturn`, `uranus`, `neptune`, `ring.png` | [Solar System Scope](https://www.solarsystemscope.com/textures/), based on data of NASA | [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) |
| `titan` | One color | |
| `stars.bin` | [Yale Bright Star Catalog](http://tdc-www.harvard.edu/catalogs/bsc5.html), 5th edition: direction in the ecliptic, brightness and color of 9,096 stars, 8 bytes each | Public domain |
| `small.jpg` | All of the maps above, 256 x 128 each | As above |

Nobody has photographed all of `triton`, `miranda`, `ariel`, `umbriel`, `titania` and `oberon`. What is
missing has the average color.

With `orbit.online`, the program itself gets a new picture of the clouds from NASA GIBS once a day (`src/clouds.rs`).

The model of the space station had 2.7 million triangles. A program outside of this one has left out what cannot be seen
from outside, joined triangles whose shape differs by less than 5 centimeters, made the rods of the masts thicker, and
worked out how open each corner is. 180,000 are left. The file from NASA has lost where the textures of the radiators and
two tanks belong; those were laid on again. `station*.png` are not pictures, but numbers packed as one (`src/hull.rs`).

A `.map` file is a row of JPEG pictures that lie below each other, so that several threads can read one: the number of
pictures, the width and height of all together, and the length of each picture, as 32-bit numbers, then the pictures.
