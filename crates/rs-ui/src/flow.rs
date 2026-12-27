//! Pictures that flow into a small place beside them and out of it again: a window into its button
//! on the taskbar, an app folder into its icon.
//!
//! Every frame is drawn from one picture, a row at a time and with a few threads if it is large.
//! That takes about a millisecond for a whole screen, so it keeps up with fast monitors. Drawing it
//! as strips of a DWM thumbnail looks simpler, but Windows needs 25 ms for 120 of them.

use std::{
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

use rs_ipc::config::{Edge, Movement};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Dwm::DwmFlush,
    UI::WindowsAndMessaging::{
        SW_SHOWNOACTIVATE, ShowWindow, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    },
};

use crate::{
    motion,
    surface::Surface,
    window::{Window, WindowHandler, WindowOptions},
};

/// What is left of the size when a picture shrinks.
const SMALL: f32 = 0.12;
/// Below this many pixels, more threads only cost time.
const LARGE: usize = 250_000;
const THREADS: usize = 8;
/// The last picture stays until the window itself is there, but not longer than this.
const PATIENCE: Duration = Duration::from_millis(600);
/// From then on a program has this long to draw itself, and the picture fades over it.
const OVERLAP: Duration = Duration::from_millis(60);
const FADE: Duration = Duration::from_millis(110);

/// The way of a rectangle into a small one beside it. Seen from there: `depth` grows towards it,
/// `side` runs along it.
pub struct Path {
    movement: Movement,
    edge: Edge,
    depth: (f32, f32),
    side: (f32, f32),
    /// Depth of the button, and the two sides of the opening.
    goal: f32,
    mouth: (f32, f32),
}

/// Slow at both ends, so that nothing jerks.
fn ease(share: f32) -> f32 {
    let x = share.clamp(0.0, 1.0);
    x * x * x * (x * (6.0 * x - 15.0) + 10.0)
}

fn mix(from: f32, to: f32, share: f32) -> f32 {
    from + (to - from) * share
}

impl Path {
    pub fn new(window: RECT, button: RECT, edge: Edge, movement: Movement) -> Self {
        let turn = |r: RECT| {
            let (x, y) = ((r.left as f32, r.right as f32), (r.top as f32, r.bottom as f32));
            match edge {
                Edge::Bottom => (y, x),
                Edge::Top => ((-y.1, -y.0), x),
                Edge::Right => (x, y),
                Edge::Left => ((-x.1, -x.0), y),
            }
        };
        let ((depth, side), (into, across)) = (turn(window), turn(button));
        // Almost a point, so that it begins and ends like the tip of an arrow.
        let (middle, half) = ((across.0 + across.1) / 2.0, (across.1 - across.0) * 0.05);
        Self {
            movement,
            edge,
            depth,
            side,
            goal: mix(into.0, into.1, 0.5),
            mouth: (middle - half, middle + half),
        }
    }

    pub fn length(&self, out: bool) -> Duration {
        Duration::from_millis(match (self.movement, out) {
            (Movement::Flow, false) => 360,
            (Movement::Flow, true) => 320,
            _ if out => 190,
            _ => 220,
        })
    }

    /// From 1 to 0.
    fn opacity(&self, time: f32) -> f32 {
        match self.movement {
            Movement::Flow => 1.0 - ease((time - 0.78) / 0.22),
            _ => 1.0 - ease(time / 0.85),
        }
    }

    /// Both ends of the picture. The near one goes ahead and the far one follows, so the picture
    /// is drawn out between them instead of rushing by.
    fn ends(&self, time: f32) -> (f32, f32) {
        let (far, near) = self.depth;
        match self.movement {
            Movement::Flow => (
                mix(far, self.goal, ease((time - 0.22) / 0.78)),
                mix(near, self.goal, ease(time / 0.66)),
            ),
            _ => {
                let half = (near - far) * SMALL / 2.0;
                let share = ease(time);
                (mix(far, self.goal - half, share), mix(near, self.goal + half, share))
            }
        }
    }

    /// Both sides at a depth.
    fn sides(&self, depth: f32, time: f32) -> (f32, f32) {
        let (mouth, share) = match self.movement {
            Movement::Flow => {
                let way = self.goal - self.depth.0;
                let bend = if way > 60.0 {
                    let on = ((depth - self.depth.0) / way).clamp(0.0, 1.0);
                    on * on * (3.0 - 2.0 * on)
                } else {
                    // The window lies below the bar. It only shrinks.
                    ease(time)
                };
                (self.mouth, ease(time / 0.6) * bend)
            }
            _ => {
                let middle = (self.mouth.0 + self.mouth.1) / 2.0;
                let half = (self.side.1 - self.side.0) * SMALL / 2.0;
                ((middle - half, middle + half), ease(time))
            }
        };
        (mix(self.side.0, mouth.0, share), mix(self.side.1, mouth.1, share))
    }

    /// What is on each line across the way, counted from `start` on the screen: the share of the
    /// picture from its top or left, and where it begins and ends.
    fn lines(&self, start: i32, count: usize, time: f32) -> Vec<Option<(f32, f32, f32)>> {
        let ends = self.ends(time);
        let backwards = matches!(self.edge, Edge::Top | Edge::Left);
        let line = |index: usize| {
            let at = start as f32 + index as f32 + 0.5;
            let depth = if backwards { -at } else { at };
            let share = (depth - ends.0) / (ends.1 - ends.0);
            if !(0.0..1.0).contains(&share) {
                return None;
            }
            let (near, far) = self.sides(depth, time);
            Some((if backwards { 1.0 - share } else { share }, near, far))
        };
        (0..count).map(line).collect()
    }

    fn draw(&self, picture: &Picture, time: f32, corner: POINT, to: &mut Surface) {
        let (width, height) = to.size();
        let upright = matches!(self.edge, Edge::Top | Edge::Bottom);
        let lines = if upright {
            self.lines(corner.y, height, time)
        } else {
            self.lines(corner.x, width, time)
        };
        let pixels = to.pixels();
        let row = |y: usize, row: &mut [u32]| {
            row.fill(0);
            if upright {
                picture.across(row, lines[y], corner.x as f32);
            } else {
                picture.along(row, &lines, corner.y as f32 + y as f32 + 0.5);
            }
        };
        let threads = if pixels.len() < LARGE {
            1
        } else {
            std::thread::available_parallelism().map_or(1, |count| count.get().min(THREADS))
        };
        let band = height.div_ceil(threads);
        std::thread::scope(|scope| {
            for (index, part) in pixels.chunks_mut(band * width).enumerate() {
                let mut work = move || {
                    for (y, line) in part.chunks_exact_mut(width).enumerate() {
                        row(index * band + y, line);
                    }
                };
                if threads == 1 {
                    work();
                } else {
                    scope.spawn(work);
                }
            }
        });
    }
}

/// A picture of a window, with its shadow, and where it is on the screen.
pub struct Picture {
    pub place: RECT,
    pub width: usize,
    /// Premultiplied `0xAARRGGBB`.
    pub pixels: Vec<u32>,
}

impl Picture {
    fn height(&self) -> usize {
        self.pixels.len() / self.width
    }

    /// One row of the picture, squeezed between two sides.
    fn across(&self, to: &mut [u32], line: Option<(f32, f32, f32)>, side: f32) {
        let Some((share, near, far)) = line else { return };
        let (above, below, down) = neighbours(share * self.height() as f32, self.height());
        let above = &self.pixels[above * self.width..][..self.width];
        let below = &self.pixels[below * self.width..][..self.width];
        let from = ((near - side).round().max(0.0) as usize).min(to.len());
        let end = ((far - side).round().max(0.0) as usize).min(to.len());
        let step = self.width as f32 / (far - near).max(1.0);
        let most = (self.width as i64 - 1) << 16;
        // In 1/65536 of a pixel.
        let mut at = (((from as f32 + 0.5 + side - near) * step - 0.5) * 65536.0) as i64;
        let step = (step * 65536.0) as i64;
        for pixel in &mut to[from.min(end)..end] {
            let x = at.clamp(0, most);
            let (left, on) = ((x >> 16) as usize, (x >> 8 & 255) as u32);
            let right = (left + 1).min(self.width - 1);
            let upper = blend(above[left], above[right], on);
            let lower = blend(below[left], below[right], on);
            *pixel = blend(upper, lower, down);
            at += step;
        }
    }

    /// The same if the picture goes to the side: every column has its own height.
    fn along(&self, to: &mut [u32], lines: &[Option<(f32, f32, f32)>], y: f32) {
        let height = self.height();
        for (pixel, line) in to.iter_mut().zip(lines) {
            let Some((share, near, far)) = *line else { continue };
            if y < near || y >= far {
                continue;
            }
            let (left, right, on) = neighbours(share * self.width as f32, self.width);
            let (above, below, down) =
                neighbours((y - near) / (far - near) * height as f32, height);
            let at = |x: usize, y: usize| self.pixels[y * self.width + x];
            let upper = blend(at(left, above), at(right, above), on);
            let lower = blend(at(left, below), at(right, below), on);
            *pixel = blend(upper, lower, down);
        }
    }
}

/// The two pixels around a place, and how far it is on the way to the second, up to 256.
fn neighbours(at: f32, count: usize) -> (usize, usize, u32) {
    let at = ((at - 0.5) * 256.0).round().clamp(0.0, (count as f32 - 1.0) * 256.0) as usize;
    let first = at >> 8;
    (first, (first + 1).min(count - 1), (at & 255) as u32)
}

#[inline]
fn blend(a: u32, b: u32, share: u32) -> u32 {
    let half = |a: u32, b: u32| {
        ((a & 0x00ff_00ff) * (256 - share) + (b & 0x00ff_00ff) * share) >> 8 & 0x00ff_00ff
    };
    half(a, b) | half(a >> 8, b >> 8) << 8
}

struct Nothing;

impl WindowHandler for Nothing {
    fn message(&self, _: HWND, _: u32, _: WPARAM, _: LPARAM) -> Option<LRESULT> {
        None
    }
}

/// Lets `picture` flow out of `icon`, or into it, on a thread of its own that ends with it. `edge`
/// is the side of the picture where the icon is. `then` runs on that thread while the last frame
/// is still on the screen, and at once if nothing is to move.
///
/// Returns when the first frame is there, so that the window itself can go away.
pub fn play(
    picture: Picture,
    icon: RECT,
    edge: Edge,
    out: bool,
    then: impl FnOnce() + Send + 'static,
) {
    let movement = motion::movement();
    if movement == Movement::Off || picture.width == 0 {
        return then();
    }
    let (sender, ready) = mpsc::channel();
    let spawned = std::thread::Builder::new().name("flow".into()).spawn(move || {
        let path = Path::new(picture.place, icon, edge, movement);
        let begun = move || _ = sender.send(());
        if let Err(error) = run(&picture, &path, icon, out, begun, then, None) {
            tracing::warn!(%error, "a movement ended early");
        }
    });
    if let Err(error) = spawned {
        return tracing::error!(%error, "no thread for a movement");
    }
    // The channel also closes when something goes wrong.
    let _ = ready.recv_timeout(Duration::from_millis(80));
}

/// The same on this thread. `begun` is called when the first frame is on the screen, and `then`
/// in any case. The window of another program is on the screen as soon as `there` says so. Without
/// it, `then` has shown the same picture already.
pub fn run(
    picture: &Picture,
    path: &Path,
    icon: RECT,
    out: bool,
    begun: impl FnOnce(),
    then: impl FnOnce(),
    there: Option<&dyn Fn() -> bool>,
) -> windows::core::Result<()> {
    let stage = frames(picture, path, icon, out, begun);
    then();
    let (stage, surface, corner) = stage?;
    if !out {
        return Ok(());
    }
    let Some(there) = there else {
        // Both have a shadow, which must not be seen twice for long.
        next_frame();
        return Ok(());
    };
    let waiting = Instant::now();
    while !there() && waiting.elapsed() < PATIENCE {
        next_frame();
    }
    tracing::debug!(waited = ?waiting.elapsed(), "the window is there");
    std::thread::sleep(OVERLAP);
    let fading = Instant::now();
    while fading.elapsed() < FADE {
        let left = 1.0 - fading.elapsed().as_secs_f32() / FADE.as_secs_f32();
        surface.show(stage.hwnd(), corner, (left.max(0.0) * 255.0) as u8)?;
        next_frame();
    }
    Ok(())
}

fn next_frame() {
    // SAFETY: no arguments. Waits for the next frame of the screen.
    if unsafe { DwmFlush() }.is_err() {
        std::thread::sleep(Duration::from_millis(8));
    }
}

fn frames(
    picture: &Picture,
    path: &Path,
    icon: RECT,
    out: bool,
    begun: impl FnOnce(),
) -> windows::core::Result<(Window, Surface, POINT)> {
    let place = picture.place;
    let whole = RECT {
        left: place.left.min(icon.left),
        top: place.top.min(icon.top),
        right: place.right.max(icon.right),
        bottom: place.bottom.max(icon.bottom),
    };
    let options = WindowOptions {
        class: "rs-flow",
        title: "",
        style: WS_POPUP,
        ex_style: WS_EX_LAYERED
            | WS_EX_TRANSPARENT
            | WS_EX_TOPMOST
            | WS_EX_TOOLWINDOW
            | WS_EX_NOACTIVATE,
        rect: whole,
    };
    let stage = Window::create(&options, Rc::new(Nothing))?;
    let (width, height) = (whole.right - whole.left, whole.bottom - whole.top);
    let mut surface = Surface::new(width as usize, height as usize)?;
    let corner = POINT { x: whole.left, y: whole.top };
    let mut begun = Some(begun);
    let mut start: Option<Instant> = None;
    let (mut count, mut slowest) = (0u32, Duration::ZERO);
    loop {
        let passed = start.map_or(0.0, |start| start.elapsed().as_secs_f32());
        let time = (passed / path.length(out).as_secs_f32()).min(1.0);
        let at = if out { 1.0 - time } else { time };
        let drawing = Instant::now();
        path.draw(picture, at, corner, &mut surface);
        surface.show(stage.hwnd(), corner, (path.opacity(at) * 255.0) as u8)?;
        (count, slowest) = (count + 1, slowest.max(drawing.elapsed()));
        if start.is_none() {
            // SAFETY: our own live window.
            let _ = unsafe { ShowWindow(stage.hwnd(), SW_SHOWNOACTIVATE) };
        }
        next_frame();
        if let Some(begun) = begun.take() {
            begun();
            start = Some(Instant::now());
        }
        if time >= 1.0 {
            tracing::debug!(count, ?slowest, width, height, "frames of a movement");
            return Ok((stage, surface, corner));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLACE: RECT = RECT { left: 100, top: 40, right: 164, bottom: 90 };
    const ICONS: [(Edge, RECT); 4] = [
        (Edge::Left, RECT { left: 10, top: 50, right: 50, bottom: 90 }),
        (Edge::Right, RECT { left: 200, top: 50, right: 240, bottom: 90 }),
        (Edge::Top, RECT { left: 110, top: 0, right: 150, bottom: 30 }),
        (Edge::Bottom, RECT { left: 110, top: 100, right: 150, bottom: 140 }),
    ];

    fn picture() -> Picture {
        let pixels = (0..64 * 50).map(|index| 0xff00_0000 | index).collect();
        Picture { place: PLACE, width: 64, pixels }
    }

    #[test]
    fn it_starts_as_the_picture_and_ends_as_nothing() {
        let corner = POINT { x: PLACE.left, y: PLACE.top };
        for movement in [Movement::Flow, Movement::Shrink] {
            for (edge, icon) in ICONS {
                let path = Path::new(PLACE, icon, edge, movement);
                let mut surface = Surface::new(64, 50).unwrap();
                path.draw(&picture(), 0.0, corner, &mut surface);
                assert!(surface.pixels() == picture().pixels, "{edge:?} {movement:?}");
                assert!(path.opacity(0.0) == 1.0 && path.opacity(1.0) == 0.0);
            }
        }
    }

    #[test]
    fn it_is_pointed_at_the_icon() {
        let place = RECT { left: 100, top: 0, right: 500, bottom: 400 };
        let icon = RECT { left: 20, top: 180, right: 60, bottom: 220 };
        let path = Path::new(place, icon, Edge::Left, Movement::Flow);
        // Coming out: first a tip, then more and more of it.
        for time in [0.8, 0.7, 0.62] {
            let lines = path.lines(0, 500, time);
            let sizes: Vec<f32> = lines.iter().flatten().map(|(_, near, far)| far - near).collect();
            assert!(sizes.len() > 20 && sizes[0] < 8.0, "a tip at the icon: {time}");
            assert!(sizes.windows(2).all(|pair| pair[0] <= pair[1] + 0.01), "and never a box");
            assert!(sizes[sizes.len() - 1] > 2.0 * sizes[0]);
        }
    }

    #[test]
    fn many_threads_draw_the_same() {
        let place = RECT { left: 0, top: 0, right: 900, bottom: 600 };
        let pixels: Vec<u32> = (0..900 * 600).map(|i: u32| i.wrapping_mul(2654435761)).collect();
        let picture = Picture { place, width: 900, pixels };
        let icon = RECT { left: 400, top: 620, right: 440, bottom: 660 };
        let path = Path::new(place, icon, Edge::Bottom, Movement::Flow);
        let mut surface = Surface::new(900, 660).unwrap();
        path.draw(&picture, 0.4, POINT::default(), &mut surface);
        let lines = path.lines(0, 660, 0.4);
        for y in [0, 100, 164, 165, 166, 330, 500, 659] {
            let mut row = vec![0; 900];
            picture.across(&mut row, lines[y], 0.0);
            assert!(surface.pixels()[y * 900..][..900] == row, "{y}");
        }
    }
}
