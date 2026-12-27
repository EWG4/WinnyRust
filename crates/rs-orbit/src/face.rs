//! What lies over the sky: the clock, the weather, who has written, and what is known about a planet.
//!
//! It is drawn into a layer of its own, and only when something on it changes.

use std::{collections::HashMap, rc::Rc};

use rs_ui::{
    canvas::Canvas,
    geometry::{Color, Rect, rect},
    image::Image,
    text::{Mask, Text, Type},
};
use windows::Win32::Foundation::RECT;

use crate::scene::Target;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Act {
    Go(Target),
    /// Lets time run, or back to now.
    Time,
    Settings,
    Close,
    /// Asks whether the weather may be fetched.
    Offer,
    Allow,
    Refuse,
    /// Leaves, and shows who has written.
    Notices,
}

/// What a panel says.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Card {
    pub title: String,
    pub kind: String,
    pub about: String,
    pub facts: Vec<(String, String)>,
    /// These change.
    pub now: Vec<(String, String)>,
    pub color: u32,
    pub moons: Vec<(usize, String)>,
}

/// Everything there is to show.
#[derive(Clone, Default)]
pub struct Show {
    pub time: String,
    pub date: String,
    /// A picture and a few words.
    pub weather: Option<(Rc<Image>, String)>,
    /// There is no weather because nobody was asked yet.
    pub offer: bool,
    pub asking: bool,
    pub icons: Vec<Rc<Image>>,
    pub globe: Option<Rc<Image>>,
    pub target: Option<Target>,
    pub card: Option<Card>,
    /// From 0 to 1.
    pub card_light: f32,
    pub tools_light: f32,
    pub hovered: Option<Act>,
    /// The date, while time runs faster.
    pub far: Option<String>,
}

type Key = (String, u32, u32, u32, bool);

pub struct Face {
    text: Text,
    /// Rendered text with its shadow. The flag says whether the last drawing used it.
    masks: HashMap<Key, (Rc<Mask>, Rc<Mask>, bool)>,
    width: usize,
    height: usize,
    /// Pixels for a point.
    scale: f32,
    pixels: Vec<u32>,
    /// The used part of every row.
    spans: Vec<(u32, u32)>,
    zones: Vec<(Rect, Act)>,
    /// Small pictures of the planets.
    pub thumbs: Vec<(Target, &'static str, Rc<Image>)>,
}

const CLOCK: Type = Type::display(82.0, 380);
const DATE: Type = Type::display(19.0, 520);
const TITLE: Type = Type::display(44.0, 640);
const KIND: Type = Type::text(15.0, 600);
const BODY: Type = Type::text(15.0, 500);
const FACT: Type = Type::text(14.0, 540);
const VALUE: Type = Type::text(14.0, 660);
const NAME: Type = Type::text(12.5, 600);

#[derive(Clone, Copy, PartialEq)]
enum From {
    Left,
    Middle,
    Right,
}

impl Face {
    pub fn new(width: usize, height: usize, dpi: f32) -> windows::core::Result<Self> {
        // As large on every screen, but never too small to read.
        let scale = (height as f32 / 1080.0).max(dpi * 0.85);
        Ok(Self {
            text: Text::get()?,
            masks: HashMap::new(),
            width,
            height,
            scale,
            pixels: vec![0; width * height],
            spans: vec![(0, 0); height],
            zones: Vec::new(),
            thumbs: Vec::new(),
        })
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// What is at a pixel.
    pub fn at(&self, x: f32, y: f32) -> Option<Act> {
        let at = (x / self.scale, y / self.scale);
        self.zones.iter().rev().find(|(area, _)| area.contains(at)).map(|(_, act)| *act)
    }

    fn mask(
        &mut self,
        text: &str,
        kind: Type,
        width: f32,
        lines: usize,
    ) -> Option<(Rc<Mask>, Rc<Mask>)> {
        let key: Key = (
            text.to_owned(),
            (kind.size * 8.0) as u32,
            (kind.weight() as u32) << 8 | u32::from(kind.family_index()),
            width as u32,
            lines > 1,
        );
        if let Some((mask, shadow, used)) = self.masks.get_mut(&key) {
            *used = true;
            return Some((Rc::clone(mask), Rc::clone(shadow)));
        }
        let mask = self
            .text
            .render(text, kind, self.scale, width * self.scale, lines, false)
            .inspect_err(|error| tracing::warn!(%error, "a text cannot be drawn"))
            .ok()?;
        let reach = ((kind.size * 0.10).clamp(2.0, 7.0) * self.scale).round() as usize;
        let shadow = Rc::new(mask.blurred(reach));
        let mask = Rc::new(mask);
        self.masks.insert(key, (Rc::clone(&mask), Rc::clone(&shadow), true));
        Some((mask, shadow))
    }

    /// Returns width and height in points.
    #[expect(clippy::too_many_arguments)]
    fn write(
        &mut self,
        canvas: &mut Canvas<'_>,
        text: &str,
        kind: Type,
        (x, y): (f32, f32),
        from: From,
        width: f32,
        lines: usize,
        color: Color,
    ) -> (f32, f32) {
        let Some((mask, shadow)) = self.mask(text, kind, width, lines) else { return (0.0, 0.0) };
        let size = (mask.text_width / self.scale, mask.text_height / self.scale);
        let x = match from {
            From::Left => x,
            From::Middle => x - size.0 / 2.0,
            From::Right => x - size.0,
        };
        let place = |mask: &Mask| {
            (
                (x * self.scale).round() as i32 + mask.left,
                (y * self.scale).round() as i32 + mask.top,
            )
        };
        let dark = Color(0xff00_0000).alpha(0.42 * color.opacity());
        let (left, top) = place(&shadow);
        canvas.mask(left, top, shadow.width, shadow.height, &shadow.coverage, dark);
        let (left, top) = place(&mask);
        canvas.mask(left, top, mask.width, mask.height, &mask.coverage, color);
        size
    }

    fn picture(&self, canvas: &mut Canvas<'_>, image: &Image, (x, y): (f32, f32), light: f32) {
        let left = (x * self.scale) as i32 - image.width as i32 / 2;
        let top = (y * self.scale) as i32 - image.height as i32 / 2;
        canvas.image(left, top, image, light);
    }

    fn pixels_of(&self, area: Rect) -> RECT {
        area.to_pixels(self.scale)
    }

    pub fn draw(&mut self, show: &Show) {
        let mut pixels = std::mem::take(&mut self.pixels);
        pixels.fill(0);
        self.zones.clear();
        self.masks.values_mut().for_each(|(.., used)| *used = false);
        {
            let mut canvas = Canvas::new(&mut pixels, self.width, self.height);
            self.head(&mut canvas, show);
            if let Some(card) = show.card.as_ref().filter(|_| show.card_light > 0.01) {
                self.card(&mut canvas, card, show);
            }
            if show.tools_light > 0.01 {
                self.tools(&mut canvas, show);
            }
        }
        self.masks.retain(|_, (.., used)| *used);
        for (row, span) in pixels.chunks_exact(self.width).zip(&mut self.spans) {
            let first = row.iter().position(|pixel| *pixel != 0);
            let last = row.iter().rposition(|pixel| *pixel != 0);
            *span = first.zip(last).map_or((0, 0), |(first, last)| (first as u32, last as u32 + 1));
        }
        self.pixels = pixels;
    }

    fn head(&mut self, canvas: &mut Canvas<'_>, show: &Show) {
        let middle = self.width as f32 / self.scale / 2.0;
        let mut y = 28.0;
        // Over the large one, a small one would be too much.
        let large = show.target == Some(Target::Horizon);
        if let Some(globe) = show.globe.as_ref().filter(|_| !large) {
            let size = globe.height as f32 / self.scale;
            self.picture(canvas, globe, (middle, y + size / 2.0), 1.0);
            self.zones.push((
                rect(middle - size / 2.0, y, size, size),
                Act::Go(Target::Body(crate::bodies::EARTH)),
            ));
            y += size - 2.0;
        } else {
            y += 14.0;
        }
        let white = Color::WHITE;
        let (_, height) = self.write(
            canvas,
            &show.time,
            CLOCK,
            (middle, y),
            From::Middle,
            900.0,
            1,
            white.alpha(0.97),
        );
        y += height - 6.0;
        let (_, height) = self.write(
            canvas,
            &show.date,
            DATE,
            (middle, y),
            From::Middle,
            700.0,
            1,
            white.alpha(0.88),
        );
        y += height + 8.0;
        if let Some((picture, words)) = &show.weather {
            let picture_size = picture.width as f32 / self.scale;
            let kind = Type::text(15.5, 560);
            let width = self
                .mask(words, kind, 700.0, 1)
                .map_or(0.0, |(mask, _)| mask.text_width / self.scale);
            let left = middle - (width + picture_size + 6.0) / 2.0;
            self.picture(canvas, picture, (left + picture_size / 2.0, y + 11.0), 1.0);
            let at = (left + picture_size + 6.0, y);
            self.write(canvas, words, kind, at, From::Left, 700.0, 1, white.alpha(0.88));
            y += 34.0;
        } else if show.offer && show.tools_light > 0.01 {
            let light =
                show.tools_light * if show.hovered == Some(Act::Offer) { 1.0 } else { 0.62 };
            let at = (middle, y);
            let (width, height) = self.write(
                canvas,
                "Show the weather",
                FACT,
                at,
                From::Middle,
                400.0,
                1,
                white.alpha(light),
            );
            let area = rect(middle - width / 2.0 - 10.0, y - 5.0, width + 20.0, height + 10.0);
            self.zones.push((area, Act::Offer));
            y += 34.0;
        }
        if !show.icons.is_empty() {
            const STEP: f32 = 42.0;
            let width = show.icons.len() as f32 * STEP;
            for (index, icon) in show.icons.iter().enumerate() {
                let x = middle - width / 2.0 + (index as f32 + 0.5) * STEP;
                self.picture(canvas, icon, (x, y + 18.0), 1.0);
            }
            self.zones.push((rect(middle - width / 2.0, y, width, 38.0), Act::Notices));
            y += 44.0;
        }
        if show.asking {
            self.question(canvas, (middle, y + 4.0), show);
        }
    }

    /// Whether something may be asked from the Internet.
    fn question(&mut self, canvas: &mut Canvas<'_>, (middle, y): (f32, f32), show: &Show) {
        let area = rect(middle - 230.0, y, 460.0, 152.0);
        canvas.fill(self.pixels_of(area), 18.0 * self.scale, Color(0xee14_161c));
        canvas.stroke(
            self.pixels_of(area),
            18.0 * self.scale,
            self.scale,
            Color::WHITE.alpha(0.12),
        );
        let text = "The weather comes from open-meteo.com, which gets your place, rounded to 10 km. \
                    Where the space station is comes from celestrak.org, and the clouds of these \
                    days from NASA. Both get nothing.";
        let white = Color::WHITE;
        self.write(
            canvas,
            text,
            FACT,
            (area.x + 22.0, area.y + 18.0),
            From::Left,
            416.0,
            4,
            white.alpha(0.9),
        );
        for (index, (act, label)) in
            [(Act::Refuse, "Not now"), (Act::Allow, "Allow")].into_iter().enumerate()
        {
            let button = rect(
                area.right() - 238.0 + index as f32 * 112.0,
                area.bottom() - 50.0,
                104.0,
                34.0,
            );
            let bright = show.hovered == Some(act);
            let color = if act == Act::Allow {
                Color(0xff3d_7bff).lighten(if bright { 0.15 } else { 0.0 })
            } else {
                white.alpha(if bright { 0.20 } else { 0.11 })
            };
            canvas.fill(self.pixels_of(button), 17.0 * self.scale, color);
            let (x, _) = button.center();
            self.write(canvas, label, VALUE, (x, button.y + 7.0), From::Middle, 100.0, 1, white);
            self.zones.push((button, act));
        }
    }

    fn card(&mut self, canvas: &mut Canvas<'_>, card: &Card, show: &Show) {
        const WIDTH: f32 = 390.0;
        const LINE: f32 = 27.0;
        let light = show.card_light;
        let white = |strength: f32| Color::WHITE.alpha(strength * light);
        let size = (self.width as f32 / self.scale, self.height as f32 / self.scale);
        // It slides in a little.
        let left = size.0 - WIDTH - 84.0 + 26.0 * (1.0 - light);
        let about = self
            .mask(&card.about, BODY, WIDTH, 7)
            .map_or(0.0, |(mask, _)| mask.text_height / self.scale);
        let lines = (card.facts.len() + card.now.len()) as f32;
        let moons = if card.moons.is_empty() { 0.0 } else { 78.0 };
        let gap = if card.now.is_empty() { 0.0 } else { 14.0 };
        let height = 22.0 + 60.0 + about + 26.0 + lines * LINE + gap + moons;
        let mut y = ((size.1 - height) / 2.0 + 20.0).max(40.0);
        let color = Color(0xff00_0000 | card.color).alpha(light);
        self.write(canvas, &card.kind, KIND, (left, y), From::Left, WIDTH, 1, color);
        y += 20.0;
        self.write(
            canvas,
            &card.title,
            TITLE,
            (left - 1.0, y),
            From::Left,
            WIDTH + 60.0,
            1,
            white(1.0),
        );
        y += 62.0;
        self.write(canvas, &card.about, BODY, (left, y), From::Left, WIDTH, 7, white(0.86));
        y += about + 22.0;
        for (index, (name, value)) in card.now.iter().chain(&card.facts).enumerate() {
            if index == card.now.len() && index > 0 {
                y += gap;
            }
            let line = rect(left, y - 5.0, WIDTH, 1.0);
            if index != card.now.len() && index > 0 {
                canvas.fill(self.pixels_of(line), 0.0, white(0.09));
            }
            self.write(canvas, name, FACT, (left, y), From::Left, WIDTH, 1, white(0.62));
            self.write(canvas, value, VALUE, (left + WIDTH, y), From::Right, WIDTH, 1, white(0.95));
            y += LINE;
        }
        if !card.moons.is_empty() {
            y += 14.0;
            let step = (WIDTH / card.moons.len() as f32).min(64.0);
            for (index, (moon, name)) in card.moons.iter().enumerate() {
                let x = left + (index as f32 + 0.5) * step;
                let act = Act::Go(Target::Body(*moon));
                let bright = show.hovered == Some(act);
                if let Some(picture) = self
                    .thumbs
                    .iter()
                    .find(|(target, ..)| *target == Target::Body(*moon))
                    .map(|(.., p)| Rc::clone(p))
                {
                    self.picture(
                        canvas,
                        &picture,
                        (x, y + 16.0),
                        light * if bright { 1.0 } else { 0.85 },
                    );
                }
                let kind = Type::text(10.5, 580);
                self.write(
                    canvas,
                    name,
                    kind,
                    (x, y + 36.0),
                    From::Middle,
                    90.0,
                    1,
                    white(if bright { 1.0 } else { 0.6 }),
                );
                self.zones.push((rect(x - step / 2.0, y - 4.0, step, 60.0), act));
            }
        }
    }

    /// The buttons at the bottom.
    fn tools(&mut self, canvas: &mut Canvas<'_>, show: &Show) {
        const STEP: f32 = 66.0;
        const BUTTON: f32 = 46.0;
        let light = show.tools_light;
        let size = (self.width as f32 / self.scale, self.height as f32 / self.scale);
        let main: Vec<_> = self
            .thumbs
            .iter()
            .filter(|(target, ..)| match target {
                Target::Body(index) => *index <= crate::bodies::MOON,
                _ => true,
            })
            .map(|(target, name, picture)| (*target, *name, Rc::clone(picture)))
            .collect();
        let buttons = [
            (Act::Time, if show.far.is_some() { '\u{E769}' } else { '\u{EB9D}' }),
            (Act::Settings, '\u{E713}'),
            (Act::Close, '\u{E711}'),
        ];
        let width = main.len() as f32 * STEP + 22.0 + buttons.len() as f32 * BUTTON + 24.0;
        let step = if width > size.0 - 24.0 { STEP * (size.0 - 24.0) / width } else { STEP };
        let width = width.min(size.0 - 24.0);
        let area = rect((size.0 - width) / 2.0, size.1 - 104.0, width, 80.0);
        canvas.fill(
            self.pixels_of(area),
            24.0 * self.scale,
            Color(0xff0c_0e14).alpha(0.62 * light),
        );
        canvas.stroke(
            self.pixels_of(area),
            24.0 * self.scale,
            self.scale,
            Color::WHITE.alpha(0.10 * light),
        );
        let mut x = area.x + 12.0;
        for (target, name, picture) in main {
            let act = Act::Go(target);
            let zone = rect(x, area.y + 6.0, step, area.h - 12.0);
            let (hovered, here) = (show.hovered == Some(act), show.target == Some(target));
            if hovered || here {
                let strength = if hovered { 0.13 } else { 0.08 };
                canvas.fill(
                    self.pixels_of(zone.inset(2.0, 0.0)),
                    16.0 * self.scale,
                    Color::WHITE.alpha(strength * light),
                );
            }
            let middle = x + step / 2.0;
            self.picture(canvas, &picture, (middle, zone.y + 25.0), light);
            let color = Color::WHITE.alpha(light * if hovered || here { 1.0 } else { 0.66 });
            self.write(
                canvas,
                name,
                Type::text(11.0, 580),
                (middle, zone.y + 48.0),
                From::Middle,
                90.0,
                1,
                color,
            );
            self.zones.push((zone, act));
            x += step;
        }
        x += 10.0;
        canvas.fill(
            self.pixels_of(rect(x, area.y + 20.0, 1.0, area.h - 40.0)),
            0.0,
            Color::WHITE.alpha(0.14 * light),
        );
        x += 11.0;
        for (act, symbol) in buttons {
            let zone = rect(x, area.y + (area.h - BUTTON) / 2.0, BUTTON, BUTTON);
            let hovered = show.hovered == Some(act);
            if hovered {
                canvas.fill(
                    self.pixels_of(zone),
                    14.0 * self.scale,
                    Color::WHITE.alpha(0.13 * light),
                );
            }
            let color = Color::WHITE.alpha(light * if hovered { 1.0 } else { 0.74 });
            let kind = Type::icons(17.0);
            let (middle, center) = zone.center();
            self.write(
                canvas,
                &symbol.to_string(),
                kind,
                (middle, center - 8.5),
                From::Middle,
                60.0,
                1,
                color,
            );
            self.zones.push((zone, act));
            x += BUTTON;
        }
        // What a button does, or how fast time runs.
        let hint = match (show.hovered, &show.far) {
            (Some(Act::Time), None) => Some("Let time run".to_owned()),
            (Some(Act::Time), Some(_)) => Some("Back to now".to_owned()),
            (Some(Act::Settings), _) => Some("Settings".to_owned()),
            (Some(Act::Close), _) => Some("Close (Esc)".to_owned()),
            (_, Some(far)) => Some(far.clone()),
            _ => None,
        };
        if let Some(hint) = hint {
            let color = Color::WHITE.alpha(0.92 * light);
            self.write(
                canvas,
                &hint,
                VALUE,
                (size.0 / 2.0, area.y - 32.0),
                From::Middle,
                500.0,
                1,
                color,
            );
        }
    }

    /// Names next to what they belong to, right on the finished picture.
    pub fn names(&mut self, target: &mut [u32], names: &[(&str, (f32, f32), f32)]) {
        let mut canvas = Canvas::new(target, self.width, self.height);
        for (name, (x, y), light) in names {
            let at = (x / self.scale, y / self.scale);
            self.write(
                &mut canvas,
                name,
                NAME,
                at,
                From::Middle,
                300.0,
                1,
                Color::WHITE.alpha(*light),
            );
        }
    }

    /// A circle around what the pointer is on, or a dot.
    pub fn ring(&self, target: &mut [u32], (x, y): (f32, f32), radius: f32, light: f32) {
        let mut canvas = Canvas::new(target, self.width, self.height);
        let area = RECT {
            left: (x - radius) as i32,
            top: (y - radius) as i32,
            right: (x + radius) as i32 + 1,
            bottom: (y + radius) as i32 + 1,
        };
        canvas.stroke(area, radius, 1.4 * self.scale, Color::WHITE.alpha(light));
    }

    pub fn dot(&self, target: &mut [u32], (x, y): (f32, f32), radius: f32, color: Color) {
        let mut canvas = Canvas::new(target, self.width, self.height);
        let area = RECT {
            left: (x - radius).round() as i32,
            top: (y - radius).round() as i32,
            right: (x + radius).round() as i32,
            bottom: (y + radius).round() as i32,
        };
        canvas.fill(area, radius, color);
    }

    /// Lays everything over the finished picture.
    pub fn lay_over(&self, target: &mut [u32], light: f32) {
        let light = (light.clamp(0.0, 1.0) * 256.0) as u32;
        let rows = target.chunks_exact_mut(self.width).zip(self.pixels.chunks_exact(self.width));
        for ((row, from), (first, last)) in rows.zip(&self.spans) {
            let part = *first as usize..*last as usize;
            for (pixel, over) in row[part.clone()].iter_mut().zip(&from[part]) {
                if *over != 0 {
                    let scaled = |pixel: u32, by: u32| {
                        (((pixel & 0x00ff_00ff) * by) >> 8 & 0x00ff_00ff)
                            | ((((pixel >> 8) & 0x00ff_00ff) * by) & 0xff00_ff00)
                    };
                    let over = scaled(*over, light);
                    *pixel = (over + scaled(*pixel, 256 - (over >> 24))) | 0xff00_0000;
                }
            }
        }
    }
}
