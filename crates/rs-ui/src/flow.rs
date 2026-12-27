//! Pictures that flow into a small place beside them and out of it again: a window into its button
//! on the taskbar, an app folder into its icon.

use std::{
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

use rs_ipc::config::{Edge, Movement};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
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

/// How thick a strip is, in pixels. Thinner ones make smoother sides.
const STRIP: i32 = 5;
const MOST_STRIPS: i32 = 120;
/// What is left of the size when a picture shrinks.
const SMALL: f32 = 0.12;

/// The way of a rectangle into a small one beside it. Seen from there: `depth` grows towards it,
/// `side` runs along it.
pub struct Path {
    movement: Movement,
    edge: Edge,
    depth: (f32, f32),
    side: (f32, f32),
    /// Depth of the button, and its two sides.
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
        let (middle, half) = ((across.0 + across.1) / 2.0, (across.1 - across.0) * 0.4);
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
            (Movement::Flow, false) => 380,
            (Movement::Flow, true) => 320,
            _ if out => 190,
            _ => 220,
        })
    }

    pub fn strips(&self) -> i32 {
        match self.movement {
            Movement::Flow => ((self.depth.1 - self.depth.0) as i32 / STRIP).clamp(12, MOST_STRIPS),
            _ => 1,
        }
    }

    /// From 1 to 0. The end is only a hint: a sharp thing that rushes into a point is hard on the
    /// eyes.
    pub fn opacity(&self, time: f32) -> f32 {
        match self.movement {
            Movement::Flow => 1.0 - ease((time - 0.5) / 0.48),
            _ => 1.0 - ease(time / 0.85),
        }
    }

    /// Both ends of the picture. The near one goes ahead and the far one follows, so the picture
    /// becomes shorter instead of rushing by.
    fn ends(&self, time: f32) -> (f32, f32) {
        let (far, near) = self.depth;
        match self.movement {
            Movement::Flow => (
                mix(far, self.goal, ease((time - 0.12) / 0.88)),
                mix(near, self.goal, ease(time / 0.8)),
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
                (self.mouth, ease(time / 0.7) * bend)
            }
            _ => {
                let middle = (self.mouth.0 + self.mouth.1) / 2.0;
                let half = (self.side.1 - self.side.0) * SMALL / 2.0;
                ((middle - half, middle + half), ease(time))
            }
        };
        (mix(self.side.0, mouth.0, share), mix(self.side.1, mouth.1, share))
    }

    /// Where a strip is on the screen. 0 is the window, 1 is all of it inside the button.
    pub fn strip(&self, index: i32, count: i32, time: f32) -> Option<RECT> {
        let ends = self.ends(time);
        let at = |index: i32| mix(ends.0, ends.1, index as f32 / count as f32);
        let (far, near) = (at(index), at(index + 1));
        let side = self.sides((far + near) / 2.0, time);
        let (far, near) = (far.round() as i32, near.round() as i32);
        let (left, right) = (side.0.round() as i32, side.1.round() as i32);
        if near <= far || right <= left {
            return None;
        }
        Some(match self.edge {
            Edge::Bottom => RECT { left, top: far, right, bottom: near },
            Edge::Top => RECT { left, top: -near, right, bottom: -far },
            Edge::Right => RECT { left: far, top: left, right: near, bottom: right },
            Edge::Left => RECT { left: -near, top: left, right: -far, bottom: right },
        })
    }

    /// What is at a depth: the share of the picture from the far end, and the two sides.
    fn line(&self, depth: f32, ends: (f32, f32), time: f32) -> Option<(f32, f32, f32)> {
        let share = (depth - ends.0) / (ends.1 - ends.0);
        if !(0.0..1.0).contains(&share) {
            return None;
        }
        let sides = self.sides(depth, time);
        Some((share, sides.0, sides.1))
    }

    /// The part of the picture on a strip.
    pub fn slice(&self, index: i32, count: i32, size: SIZE) -> RECT {
        let part = |index: i32, length: i32| {
            (f64::from(length) * f64::from(index) / f64::from(count)).round() as i32
        };
        let (cx, cy) = (size.cx, size.cy);
        match self.edge {
            Edge::Bottom => {
                RECT { left: 0, top: part(index, cy), right: cx, bottom: part(index + 1, cy) }
            }
            Edge::Top => RECT {
                left: 0,
                top: cy - part(index + 1, cy),
                right: cx,
                bottom: cy - part(index, cy),
            },
            Edge::Right => {
                RECT { left: part(index, cx), top: 0, right: part(index + 1, cx), bottom: cy }
            }
            Edge::Left => RECT {
                left: cx - part(index + 1, cx),
                top: 0,
                right: cx - part(index, cx),
                bottom: cy,
            },
        }
    }
}

/// A picture of a window, with its shadow, and where it is on the screen.
pub struct Picture {
    pub place: RECT,
    pub width: usize,
    /// Premultiplied `0xAARRGGBB`.
    pub pixels: Vec<u32>,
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
        if let Err(error) =
            flow(&picture, Path::new(picture.place, icon, edge, movement), icon, out, &sender, then)
        {
            tracing::warn!(%error, "a movement ended early");
        }
    });
    if let Err(error) = spawned {
        return tracing::error!(%error, "no thread for a movement");
    }
    // The channel also closes when something goes wrong.
    let _ = ready.recv_timeout(Duration::from_millis(80));
}

fn flow(
    picture: &Picture,
    path: Path,
    icon: RECT,
    out: bool,
    sender: &mpsc::Sender<()>,
    then: impl FnOnce(),
) -> windows::core::Result<()> {
    let run = || -> windows::core::Result<Window> {
        let place = picture.place;
        let whole = RECT {
            left: place.left.min(icon.left),
            top: place.top.min(icon.top),
            right: place.right.max(icon.right),
            bottom: place.bottom.max(icon.bottom),
        };
        let stage = Window::create(
            &WindowOptions {
                class: "rs-flow",
                title: "",
                style: WS_POPUP,
                ex_style: WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE,
                rect: whole,
            },
            Rc::new(Nothing),
        )?;
        let (width, height) = (whole.right - whole.left, whole.bottom - whole.top);
        let mut surface = Surface::new(width as usize, height as usize)?;
        let corner = POINT { x: whole.left, y: whole.top };
        let mut start: Option<Instant> = None;
        loop {
            let passed = start.map_or(0.0, |start| start.elapsed().as_secs_f32());
            let time = (passed / path.length(out).as_secs_f32()).min(1.0);
            let at = if out { 1.0 - time } else { time };
            path.draw(picture, at, corner, &mut surface);
            surface.show(stage.hwnd(), corner, (path.opacity(at) * 255.0) as u8)?;
            if start.is_none() {
                // SAFETY: our own live window.
                let _ = unsafe { ShowWindow(stage.hwnd(), SW_SHOWNOACTIVATE) };
            }
            // SAFETY: no arguments. Waits for the next frame of the screen.
            if unsafe { DwmFlush() }.is_err() {
                std::thread::sleep(Duration::from_millis(8));
            }
            if start.is_none() {
                let _ = sender.send(());
                start = Some(Instant::now());
            }
            if time >= 1.0 {
                return Ok(stage);
            }
        }
    };
    let result = run();
    then();
    let stage = result?;
    if out {
        // Until the window itself is there.
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(stage);
    Ok(())
}

impl Path {
    fn draw(&self, picture: &Picture, time: f32, corner: POINT, to: &mut Surface) {
        let (width, height) = to.size();
        let (wide, high) = (picture.width, picture.pixels.len() / picture.width);
        let pixels = to.pixels();
        pixels.fill(0);
        let vertical = matches!(self.edge, Edge::Top | Edge::Bottom);
        let (lines, across) = if vertical { (height, width) } else { (width, height) };
        let start = if vertical { corner.y } else { corner.x } as f32;
        let side = if vertical { corner.x } else { corner.y } as f32;
        let ends = self.ends(time);
        let backwards = matches!(self.edge, Edge::Top | Edge::Left);
        for line in 0..lines {
            let at = start + line as f32 + 0.5;
            let Some((share, near, far)) = self.line(if backwards { -at } else { at }, ends, time)
            else {
                continue;
            };
            let share = if backwards { 1.0 - share } else { share };
            let (depth, length) = if vertical { (high, wide) } else { (wide, high) };
            let deep = (share * depth as f32 - 0.5).clamp(0.0, depth as f32 - 1.0);
            let from = ((near - side).ceil().max(0.0) as usize).min(across);
            let to = ((far - side).floor().max(0.0) as usize).min(across);
            let step = length as f32 / (far - near).max(1.0);
            for cross in from..to {
                let along = (cross as f32 + 0.5 + side - near) * step - 0.5;
                let along = along.clamp(0.0, length as f32 - 1.0);
                let (x, y) = if vertical { (along, deep) } else { (deep, along) };
                let place = if vertical { line * width + cross } else { cross * width + line };
                pixels[place] = sample(&picture.pixels, wide, high, x, y);
            }
        }
    }
}

/// Between four pixels.
fn sample(pixels: &[u32], width: usize, height: usize, x: f32, y: f32) -> u32 {
    let (x, y) = ((x * 256.0).round() as u32, (y * 256.0).round() as u32);
    let (left, top) = ((x >> 8) as usize, (y >> 8) as usize);
    let (right, below) = ((left + 1).min(width - 1), (top + 1).min(height - 1));
    let (fx, fy) = (x & 255, y & 255);
    let blend = |a: u32, b: u32, f: u32| {
        let half = |a: u32, b: u32| {
            ((a & 0x00ff_00ff) * (256 - f) + (b & 0x00ff_00ff) * f) >> 8 & 0x00ff_00ff
        };
        half(a, b) | half(a >> 8, b >> 8) << 8
    };
    let upper = blend(pixels[top * width + left], pixels[top * width + right], fx);
    let lower = blend(pixels[below * width + left], pixels[below * width + right], fx);
    blend(upper, lower, fy)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STRIPS: i32 = 40;
    const WINDOW: RECT = RECT { left: 500, top: 200, right: 1200, bottom: 650 };

    fn bounds(path: &Path, time: f32) -> Option<RECT> {
        (0..STRIPS).filter_map(|index| path.strip(index, STRIPS, time)).reduce(|a, b| RECT {
            left: a.left.min(b.left),
            top: a.top.min(b.top),
            right: a.right.max(b.right),
            bottom: a.bottom.max(b.bottom),
        })
    }

    #[test]
    fn it_starts_as_the_window_and_ends_in_the_button() {
        for (edge, button) in [
            (Edge::Bottom, RECT { left: 900, top: 1030, right: 940, bottom: 1070 }),
            (Edge::Top, RECT { left: 900, top: 4, right: 940, bottom: 44 }),
            (Edge::Left, RECT { left: 4, top: 500, right: 44, bottom: 540 }),
            (Edge::Right, RECT { left: 1876, top: 500, right: 1916, bottom: 540 }),
        ] {
            let path = Path::new(WINDOW, button, edge, Movement::Flow);
            assert_eq!(bounds(&path, 0.0), Some(WINDOW), "{edge:?}");
            assert_eq!(bounds(&path, 1.0), None, "{edge:?}");
            assert!(path.opacity(0.0) == 1.0 && path.opacity(1.0) == 0.0);
            let shrinks = Path::new(WINDOW, button, edge, Movement::Shrink);
            assert_eq!(shrinks.strip(0, 1, 0.0), Some(WINDOW), "{edge:?}");
            let small = shrinks.strip(0, 1, 1.0).unwrap();
            assert_eq!((small.right - small.left, small.bottom - small.top), (84, 54));
            let late = bounds(&path, 0.93).unwrap();
            let middle = ((late.left + late.right) / 2, (late.top + late.bottom) / 2);
            assert!((middle.0 - 920).abs() < 1000 && (middle.1 - 540).abs() < 540);
            // No gap between two strips at any time.
            for time in [0.1, 0.4, 0.7] {
                let strips: Vec<RECT> =
                    (0..STRIPS).filter_map(|index| path.strip(index, STRIPS, time)).collect();
                assert!(strips.windows(2).all(|pair| match edge {
                    Edge::Bottom => pair[0].bottom == pair[1].top,
                    Edge::Top => pair[0].top == pair[1].bottom,
                    Edge::Right => pair[0].right == pair[1].left,
                    Edge::Left => pair[0].left == pair[1].right,
                }));
            }
        }
    }

    #[test]
    fn the_first_frame_is_the_picture_itself() {
        let place = RECT { left: 100, top: 40, right: 164, bottom: 90 };
        let pixels: Vec<u32> = (0..64 * 50).map(|index| 0xff00_0000 | index).collect();
        let picture = Picture { place, width: 64, pixels: pixels.clone() };
        for (edge, icon) in [
            (Edge::Left, RECT { left: 10, top: 50, right: 50, bottom: 90 }),
            (Edge::Right, RECT { left: 200, top: 50, right: 240, bottom: 90 }),
            (Edge::Top, RECT { left: 110, top: 0, right: 150, bottom: 30 }),
        ] {
            let path = Path::new(place, icon, edge, Movement::Flow);
            let mut surface = Surface::new(64, 50).unwrap();
            path.draw(&picture, 0.0, POINT { x: 100, y: 40 }, &mut surface);
            assert!(surface.pixels() == pixels, "{edge:?}");
            path.draw(&picture, 1.0, POINT { x: 100, y: 40 }, &mut surface);
            assert!(surface.pixels().iter().all(|pixel| *pixel == 0), "{edge:?}");
        }
    }

    #[test]
    fn the_picture_is_whole() {
        let button = RECT { left: 900, top: 4, right: 940, bottom: 44 };
        let size = SIZE { cx: 700, cy: 451 };
        for edge in [Edge::Bottom, Edge::Top, Edge::Left, Edge::Right] {
            let path = Path::new(WINDOW, button, edge, Movement::Flow);
            let area: i32 = (0..STRIPS)
                .map(|index| path.slice(index, STRIPS, size))
                .map(|slice| (slice.right - slice.left) * (slice.bottom - slice.top))
                .sum();
            assert_eq!(area, 700 * 451, "{edge:?}");
        }
    }

    #[test]
    fn a_window_below_the_bar_shrinks() {
        let button = RECT { left: 600, top: 230, right: 640, bottom: 250 };
        let path = Path::new(WINDOW, button, Edge::Bottom, Movement::Flow);
        assert_eq!(bounds(&path, 0.0), Some(WINDOW));
        let half = bounds(&path, 0.5).unwrap();
        assert!(half.right - half.left < 500 && half.bottom - half.top < 300);
    }
}
