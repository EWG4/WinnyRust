//! Draws only what is different from the last frame.
//!
//! A view describes its whole frame every time, which costs little. The steps are kept instead of
//! being drawn at once, and compared with those of the last frame, square by square. Then only
//! the squares that changed are drawn and handed to Windows: usually the one thing under the
//! pointer instead of the whole screen.

use std::rc::Rc;

use windows::Win32::Foundation::RECT;

use crate::{
    canvas::Canvas, geometry::Color, image::Image, motion, packed::Packed, surface::Surface,
    text::Mask,
};

/// The side of a square, in pixels.
const SQUARE: i32 = 32;
/// Every area is handed to Windows on its own.
const MOST_AREAS: usize = 4;

/// Everything is in pixels, like the arguments of [`Canvas`].
enum Shape {
    Wipe(u32),
    Paste(Rc<Packed>),
    Fill {
        area: RECT,
        radius: f32,
        color: Color,
    },
    Stroke {
        area: RECT,
        radius: f32,
        width: f32,
        color: Color,
    },
    Pill {
        area: RECT,
        radius: f32,
        color: Color,
        strength: f32,
    },
    Trace {
        x: i32,
        top: f32,
        bottom: f32,
        color: Color,
    },
    Line {
        from: (f32, f32),
        to: (f32, f32),
        width: f32,
        color: Color,
    },
    Image {
        x: i32,
        y: i32,
        image: Rc<Image>,
        opacity: f32,
    },
    Mask {
        x: i32,
        y: i32,
        mask: Rc<Mask>,
        color: Color,
    },
    /// Drawn already, from pixels that are not ours to keep.
    Drawn,
}

struct Step {
    shape: Shape,
    clip: RECT,
    opacity: f32,
    /// The part of the frame it can touch.
    bounds: RECT,
    /// Equal for steps that look equal. Pictures count by their address, which stays theirs as long
    /// as the step lives.
    look: u64,
}

impl Step {
    fn draw(&self, canvas: &mut Canvas<'_>, within: RECT) {
        let clip = common(self.clip, within);
        if is_empty(common(self.bounds, clip)) {
            return;
        }
        canvas.set_clip_in_pixels(clip);
        canvas.set_opacity(self.opacity);
        match &self.shape {
            Shape::Wipe(pixel) => canvas.wipe(*pixel),
            Shape::Paste(packed) => canvas.paste(packed),
            Shape::Fill { area, radius, color } => canvas.fill(*area, *radius, *color),
            Shape::Stroke { area, radius, width, color } => {
                canvas.stroke(*area, *radius, *width, *color);
            }
            Shape::Pill { area, radius, color, strength } => {
                canvas.pill(*area, *radius, *color, *strength);
            }
            Shape::Trace { x, top, bottom, color } => canvas.trace(*x, *top, *bottom, *color),
            Shape::Line { from, to, width, color } => canvas.line(*from, *to, *width, *color),
            Shape::Image { x, y, image, opacity } => canvas.image(*x, *y, image, *opacity),
            Shape::Mask { x, y, mask, color } => {
                canvas.mask(*x, *y, mask.width, mask.height, &mask.coverage, *color);
            }
            Shape::Drawn => {}
        }
    }
}

/// How many squares it takes to cover a length.
fn squares(length: i32) -> i32 {
    (length + SQUARE - 1) / SQUARE
}

fn common(a: RECT, b: RECT) -> RECT {
    RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    }
}

fn around(a: RECT, b: RECT) -> RECT {
    RECT {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}

fn is_empty(area: RECT) -> bool {
    area.left >= area.right || area.top >= area.bottom
}

fn space(area: RECT) -> i64 {
    i64::from(area.right - area.left) * i64::from(area.bottom - area.top)
}

/// How a finished frame looks.
pub(crate) struct Frame {
    size: (i32, i32),
    /// Row by row, everything that touches a square, in its order.
    squares: Vec<u64>,
    /// Keeps the pictures alive, and so their addresses apart from new ones.
    steps: Vec<Step>,
    #[cfg(debug_assertions)]
    origin: (i32, i32),
}

impl Frame {
    fn new(size: (i32, i32), origin: (i32, i32), steps: Vec<Step>) -> Self {
        let _ = origin;
        let columns = squares(size.0);
        let mut squares = vec![0u64; (columns * squares(size.1)) as usize];
        for step in &steps {
            let RECT { left, top, right, bottom } = step.bounds;
            for row in top / SQUARE..=(bottom - 1) / SQUARE {
                let start = (row * columns) as usize;
                let (from, to) = (left / SQUARE, (right - 1) / SQUARE);
                for square in &mut squares[start + from as usize..=start + to as usize] {
                    *square =
                        (square.rotate_left(5) ^ step.look).wrapping_mul(0x9e37_79b9_7f4a_7c15);
                }
            }
        }
        Self {
            size,
            squares,
            steps,
            #[cfg(debug_assertions)]
            origin,
        }
    }

    pub fn whole(&self) -> RECT {
        RECT { left: 0, top: 0, right: self.size.0, bottom: self.size.1 }
    }

    /// Everything drawn anew, unless pictures that are gone were part of it.
    #[cfg(debug_assertions)]
    pub fn picture(&self) -> Option<Vec<u32>> {
        if self.steps.iter().any(|step| matches!(step.shape, Shape::Drawn)) {
            return None;
        }
        let mut pixels = vec![0; (self.size.0 * self.size.1) as usize];
        let mut canvas = Canvas::new(&mut pixels, self.size.0 as usize, self.size.1 as usize);
        canvas.set_origin(self.origin.0, self.origin.1);
        self.steps.iter().for_each(|step| step.draw(&mut canvas, self.whole()));
        Some(pixels)
    }

    /// What has to be drawn when this frame follows `before`.
    pub fn changes(&self, before: Option<&Self>) -> Vec<RECT> {
        let Some(before) = before.filter(|before| before.size == self.size) else {
            return vec![self.whole()];
        };
        let columns = squares(self.size.0) as usize;
        let mut areas: Vec<RECT> = Vec::new();
        let rows = self.squares.chunks(columns).zip(before.squares.chunks(columns));
        for (row, (now, before)) in rows.enumerate() {
            let mut column = 0;
            while column < columns {
                if now[column] == before[column] {
                    column += 1;
                    continue;
                }
                let start = column;
                while column < columns && now[column] != before[column] {
                    column += 1;
                }
                let area = RECT {
                    left: start as i32 * SQUARE,
                    top: row as i32 * SQUARE,
                    right: (column as i32 * SQUARE).min(self.size.0),
                    bottom: ((row as i32 + 1) * SQUARE).min(self.size.1),
                };
                // Mostly the same thing goes on below.
                let above = areas.iter_mut().find(|above| {
                    above.bottom == area.top && above.left < area.right && area.left < above.right
                });
                match above {
                    Some(above) => *above = around(*above, area),
                    None => areas.push(area),
                }
            }
        }
        join(&mut areas);
        areas
    }
}

/// Until there are few of them and none lies on another one.
fn join(areas: &mut Vec<RECT>) {
    if areas.len() > 24 {
        // Everything moves.
        let all = areas.iter().copied().reduce(around);
        areas.clear();
        areas.extend(all);
        return;
    }
    loop {
        let mut best: Option<(i64, usize, usize)> = None;
        for first in 0..areas.len() {
            for second in first + 1..areas.len() {
                let (a, b) = (areas[first], areas[second]);
                let waste = space(around(a, b)) - space(a) - space(b);
                let touches = !is_empty(common(a, b));
                let waste = if touches { i64::MIN } else { waste };
                if best.is_none_or(|(least, ..)| waste < least) {
                    best = Some((waste, first, second));
                }
            }
        }
        match best {
            Some((waste, first, second)) if waste <= 0 || areas.len() > MOST_AREAS => {
                let other = areas.swap_remove(second);
                areas[first] = around(areas[first], other);
            }
            _ => return,
        }
    }
}

/// Takes the place of a [`Canvas`] while a view draws.
pub(crate) struct Recorder<'a> {
    surface: &'a mut Option<Surface>,
    size: (i32, i32),
    /// Where the point 0, 0 of everything drawn is.
    origin: (i32, i32),
    clip: RECT,
    opacity: f32,
    steps: Vec<Step>,
    /// How many steps are on the surface already, because somebody needed the pixels.
    drawn: Option<usize>,
}

impl<'a> Recorder<'a> {
    pub fn new(surface: &'a mut Option<Surface>, size: (i32, i32), origin: (i32, i32)) -> Self {
        let clip = RECT { left: 0, top: 0, right: size.0, bottom: size.1 };
        Self { surface, size, origin, clip, opacity: 1.0, steps: Vec::new(), drawn: None }
    }

    pub fn clip(&self) -> RECT {
        let (x, y) = self.origin;
        let RECT { left, top, right, bottom } = self.clip;
        RECT { left: left - x, top: top - y, right: right - x, bottom: bottom - y }
    }

    pub fn set_clip(&mut self, clip: RECT) {
        let clip = self.placed(clip);
        self.clip = RECT {
            left: clip.left.clamp(0, self.size.0),
            top: clip.top.clamp(0, self.size.1),
            right: clip.right.clamp(0, self.size.0),
            bottom: clip.bottom.clamp(0, self.size.1),
        };
    }

    pub fn opacity(&self) -> f32 {
        self.opacity
    }

    pub fn set_opacity(&mut self, opacity: f32) {
        // As exact as the canvas is.
        self.opacity = (opacity.clamp(0.0, 1.0) * 255.0 + 0.5).floor() / 255.0;
    }

    fn placed(&self, area: RECT) -> RECT {
        let (x, y) = self.origin;
        RECT {
            left: area.left + x,
            top: area.top + y,
            right: area.right + x,
            bottom: area.bottom + y,
        }
    }

    fn add(&mut self, shape: Shape, area: RECT, look: u64) {
        let bounds = common(self.placed(area), self.clip);
        if is_empty(bounds) || self.opacity == 0.0 {
            return;
        }
        let place = [bounds.left, bounds.top, bounds.right, bounds.bottom];
        let look = motion::key((look, place, self.opacity.to_bits()));
        let (clip, opacity) = (self.clip, self.opacity);
        self.steps.push(Step { shape, clip, opacity, bounds, look });
    }

    /// Everything, wherever the origin is.
    fn everywhere(&self) -> RECT {
        let (x, y) = self.origin;
        RECT { left: -x, top: -y, right: self.size.0 - x, bottom: self.size.1 - y }
    }

    pub fn wipe(&mut self, pixel: u32) {
        self.add(Shape::Wipe(pixel), self.everywhere(), motion::key((0, pixel)));
    }

    pub fn paste(&mut self, packed: &Rc<Packed>) {
        let look = motion::key((1, Rc::as_ptr(packed) as usize));
        self.add(Shape::Paste(Rc::clone(packed)), self.everywhere(), look);
    }

    pub fn fill(&mut self, area: RECT, radius: f32, color: Color) {
        if color.0 >> 24 != 0 {
            let look = motion::key((2, corners(area), radius.to_bits(), color.0));
            self.add(Shape::Fill { area, radius, color }, area, look);
        }
    }

    pub fn stroke(&mut self, area: RECT, radius: f32, width: f32, color: Color) {
        if color.0 >> 24 != 0 {
            let look = motion::key((3, corners(area), [radius, width].map(f32::to_bits), color.0));
            self.add(Shape::Stroke { area, radius, width, color }, area, look);
        }
    }

    pub fn pill(&mut self, area: RECT, radius: f32, color: Color, strength: f32) {
        if strength > 0.0 {
            let look =
                motion::key((4, corners(area), [radius, strength].map(f32::to_bits), color.0));
            self.add(Shape::Pill { area, radius, color, strength }, area, look);
        }
    }

    pub fn trace(&mut self, x: i32, top: f32, bottom: f32, color: Color) {
        let area =
            RECT { left: x, top: top.floor() as i32, right: x + 1, bottom: bottom.ceil() as i32 };
        let look = motion::key((5, x, [top, bottom].map(f32::to_bits), color.0));
        self.add(Shape::Trace { x, top, bottom, color }, area, look);
    }

    pub fn line(&mut self, from: (f32, f32), to: (f32, f32), width: f32, color: Color) {
        let margin = width / 2.0 + 1.0;
        let area = RECT {
            left: (from.0.min(to.0) - margin).floor() as i32,
            top: (from.1.min(to.1) - margin).floor() as i32,
            right: (from.0.max(to.0) + margin).ceil() as i32,
            bottom: (from.1.max(to.1) + margin).ceil() as i32,
        };
        let look = motion::key((6, [from.0, from.1, to.0, to.1, width].map(f32::to_bits), color.0));
        self.add(Shape::Line { from, to, width, color }, area, look);
    }

    pub fn image(&mut self, x: i32, y: i32, image: &Rc<Image>, opacity: f32) {
        let look = motion::key((7, Rc::as_ptr(image) as usize, [x, y], opacity.to_bits()));
        let area = sized(x, y, image.width, image.height);
        self.add(Shape::Image { x, y, image: Rc::clone(image), opacity }, area, look);
    }

    pub fn mask(&mut self, x: i32, y: i32, mask: &Rc<Mask>, color: Color) {
        let look = motion::key((8, Rc::as_ptr(mask) as usize, [x, y], color.0));
        let area = sized(x, y, mask.width, mask.height);
        self.add(Shape::Mask { x, y, mask: Rc::clone(mask), color }, area, look);
    }

    /// A picture that may be gone after this call, such as one of a film. Counts as new in every
    /// frame.
    pub fn image_now(&mut self, x: i32, y: i32, image: &Image, opacity: f32) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        if let Err(error) = self.draw_now() {
            tracing::error!(%error, "a picture is missing");
            return;
        }
        let (origin, clip, opacity_of_all) = (self.origin, self.clip, self.opacity);
        if let Some(mut canvas) = self.canvas() {
            canvas.set_origin(origin.0, origin.1);
            canvas.set_clip_in_pixels(clip);
            canvas.set_opacity(opacity_of_all);
            canvas.image(x, y, image, opacity);
        }
        let area = sized(x, y, image.width, image.height);
        self.add(Shape::Drawn, area, motion::key((9, NEXT.fetch_add(1, Ordering::Relaxed))));
        self.drawn = Some(self.steps.len());
    }

    fn canvas(&mut self) -> Option<Canvas<'_>> {
        let size = (self.size.0 as usize, self.size.1 as usize);
        self.surface.as_mut().map(|surface| Canvas::new(surface.pixels(), size.0, size.1))
    }

    fn prepare(&mut self) -> windows::core::Result<()> {
        if self.surface.is_none() {
            *self.surface = Some(Surface::new(self.size.0 as usize, self.size.1 as usize)?);
        }
        Ok(())
    }

    fn draw(&mut self, from: usize, areas: &[RECT]) -> windows::core::Result<()> {
        self.prepare()?;
        let steps = std::mem::take(&mut self.steps);
        let origin = self.origin;
        if let Some(mut canvas) = self.canvas() {
            canvas.set_origin(origin.0, origin.1);
            let begins = |step: &Step| matches!(step.shape, Shape::Wipe(_) | Shape::Paste(_));
            let is_covered = from > 0 || steps.first().is_some_and(begins);
            for &area in areas {
                if !is_covered {
                    // The last frame may still be there.
                    canvas.set_clip_in_pixels(area);
                    canvas.wipe(0);
                }
                steps.iter().skip(from).for_each(|step| step.draw(&mut canvas, area));
            }
        }
        self.steps = steps;
        Ok(())
    }

    /// From here on the surface holds the whole frame as far as it has come.
    fn draw_now(&mut self) -> windows::core::Result<()> {
        let whole = RECT { left: 0, top: 0, right: self.size.0, bottom: self.size.1 };
        self.draw(self.drawn.unwrap_or(0), &[whole])?;
        self.drawn = Some(self.steps.len());
        Ok(())
    }

    /// The pixels so far, finished: `pack` makes something of them that looks the same, and the
    /// next frames can start with it.
    pub fn bake(&mut self, pack: impl FnOnce(&[u32]) -> Packed) -> Option<Rc<Packed>> {
        if let Err(error) = self.draw_now() {
            tracing::error!(%error, "no background");
            return None;
        }
        let packed = Rc::new(pack(self.surface.as_mut()?.pixels()));
        self.steps.clear();
        self.paste(&packed);
        self.drawn = Some(self.steps.len());
        Some(packed)
    }

    /// Draws what is missing. `held` is what the surface shows, if it shows a whole frame, and
    /// `shown` is what is on the screen. Also tells whether the surface is whole now.
    pub fn finish(
        mut self,
        held: Option<&Frame>,
        shown: Option<&Frame>,
        wants_all: bool,
    ) -> windows::core::Result<(Frame, bool)> {
        if self.drawn.is_some() {
            self.draw_now()?;
            return Ok((Frame::new(self.size, self.origin, self.steps), true));
        }
        let held = held.filter(|_| self.surface.is_some());
        let frame = Frame::new(self.size, self.origin, std::mem::take(&mut self.steps));
        let before = if held.is_some() || wants_all { held } else { shown };
        let areas = frame.changes(before);
        self.steps = frame.steps;
        let is_whole = held.is_some() || areas.first() == Some(&self.whole());
        if !areas.is_empty() {
            self.draw(0, &areas)?;
        }
        Ok((Frame { steps: self.steps, ..frame }, is_whole))
    }

    fn whole(&self) -> RECT {
        RECT { left: 0, top: 0, right: self.size.0, bottom: self.size.1 }
    }
}

fn corners(area: RECT) -> [i32; 4] {
    [area.left, area.top, area.right, area.bottom]
}

fn sized(x: i32, y: i32, width: usize, height: usize) -> RECT {
    RECT { left: x, top: y, right: x + width as i32, bottom: y + height as i32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (i32, i32) = (400, 300);

    type Paint<'a> = &'a dyn Fn(&mut Recorder<'_>);

    /// The frame and the pixels of a surface that went from one picture to the next.
    fn follow(paints: &[Paint<'_>]) -> (Vec<u32>, Vec<Vec<RECT>>) {
        let mut surface = None;
        let (mut last, mut all): (Option<Frame>, _) = (None, Vec::new());
        for paint in paints {
            let mut recorder = Recorder::new(&mut surface, SIZE, (10, 10));
            recorder.wipe(0xff10_2030);
            paint(&mut recorder);
            let (frame, is_whole) = recorder.finish(last.as_ref(), last.as_ref(), false).unwrap();
            assert!(is_whole);
            all.push(frame.changes(last.as_ref()));
            last = Some(frame);
        }
        (surface.unwrap().pixels().to_vec(), all)
    }

    fn square(x: i32, y: i32) -> RECT {
        RECT { left: x, top: y, right: x + 40, bottom: y + 40 }
    }

    #[test]
    fn a_change_looks_like_a_new_picture() {
        let image = Rc::new(Image::new(20, 20, vec![0x8080_0000; 400]));
        let scene = |x: i32| {
            let image = Rc::clone(&image);
            move |r: &mut Recorder<'_>| {
                r.fill(square(40, 40), 9.0, Color::WHITE.alpha(0.5));
                r.stroke(square(x, 60), 9.0, 1.0, Color::WHITE);
                r.pill(square(x + 5, 90), 12.0, Color::rgb(0x3366ff).alpha(0.4), 0.7);
                r.line((x as f32, 0.0), (200.0, 150.0), 2.0, Color::WHITE);
                r.trace(x, 10.5, 60.25, Color::WHITE);
                r.set_clip(RECT { left: 0, top: 0, right: 300, bottom: 120 });
                r.set_opacity(0.5);
                r.image(x, 110, &image, 0.8);
            }
        };
        let (stepwise, _) = follow(&[&scene(20), &scene(61), &scene(150), &scene(151)]);
        let (at_once, _) = follow(&[&scene(151)]);
        assert!(stepwise == at_once);
        let now = |r: &mut Recorder<'_>| {
            scene(20)(r);
            r.image_now(5, 5, &image, 1.0);
            r.fill(square(0, 0), 3.0, Color::WHITE.alpha(0.3));
        };
        let later = |r: &mut Recorder<'_>| {
            scene(20)(r);
            r.image(5, 5, &image, 1.0);
            r.fill(square(0, 0), 3.0, Color::WHITE.alpha(0.3));
        };
        assert!(follow(&[&now]).0 == follow(&[&scene(99), &later]).0);
    }

    #[test]
    fn only_what_changed_is_drawn() {
        let two = |a: Color, b: Color| {
            move |r: &mut Recorder<'_>| {
                r.fill(square(20, 20), 5.0, a);
                r.fill(square(300, 220), 5.0, b);
            }
        };
        let (white, dark) = (Color::WHITE, Color::rgb(0));
        let (_, changes) = follow(&[&two(white, dark), &two(white, dark), &two(dark, white)]);
        assert_eq!(changes[0], [RECT { left: 0, top: 0, right: 400, bottom: 300 }]);
        assert!(changes[1].is_empty(), "nothing is different");
        assert_eq!(changes[2].len(), 2, "far apart, so not everything in between");
        assert!(changes[2].iter().map(|area| space(*area)).sum::<i64>() < 25_000);
    }

    #[test]
    fn a_baked_background_stays() {
        let keep = std::cell::RefCell::new(None);
        let first = |r: &mut Recorder<'_>| {
            r.fill(square(20, 20), 5.0, Color::WHITE);
            keep.replace(r.bake(Packed::new));
            r.fill(square(90, 20), 5.0, Color::WHITE);
        };
        let second = |r: &mut Recorder<'_>| {
            if let Some(packed) = &*keep.borrow() {
                r.paste(packed);
            }
            r.fill(square(90, 21), 5.0, Color::WHITE);
        };
        let whole = |r: &mut Recorder<'_>| {
            r.fill(square(20, 20), 5.0, Color::WHITE);
            r.fill(square(90, 21), 5.0, Color::WHITE);
        };
        assert!(follow(&[&first, &second, &second]).0 == follow(&[&whole]).0);
    }

    #[test]
    fn many_areas_become_few() {
        let mut areas: Vec<RECT> = (0..9).map(|at| square(at * 45, at * 60)).collect();
        join(&mut areas);
        assert!(areas.len() <= MOST_AREAS);
        for at in 0..9 {
            let part = square(at * 45, at * 60);
            assert!(areas.iter().any(|area| around(*area, part) == *area));
        }
    }
}
