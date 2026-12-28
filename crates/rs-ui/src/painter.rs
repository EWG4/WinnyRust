//! One frame of a view: drawing in points, and the places that react to the mouse.

use std::{cell::RefCell, collections::HashMap, hash::Hash, rc::Rc};

use windows::Win32::{
    Foundation::{POINT, RECT},
    Graphics::DirectWrite::IDWriteTextLayout,
};

use crate::{
    backdrop,
    geometry::{Color, Rect, rect},
    glass::{self, Edge},
    image::{Icon, Image},
    liquid,
    monitor::Screen,
    motion::{self, Feel, Motion},
    packed::Packed,
    reader::Notes,
    recorder::Recorder,
    text::{Mask, Text, Type},
    theme,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// Everything that determines how a piece of text looks, apart from its color.
/// The last one is how far a glow around it reaches, or 0 for the text itself.
type TextKey = (String, u32, i32, u8, i32, usize, bool, usize);

/// A text, its size and its font.
type WidthKey = (String, u32, u8, i32);

/// Rendered text and resized pictures of the last frame.
#[derive(Default)]
pub struct Cache {
    texts: HashMap<TextKey, (Rc<Mask>, bool)>,
    /// How wide a text is on one line, in points.
    widths: RefCell<HashMap<WidthKey, (f32, bool)>>,
    images: HashMap<(u64, i32), (Rc<Image>, bool)>,
    /// By place on the screen: left, top, right, bottom.
    islands: HashMap<[i32; 4], (Rc<Image>, bool)>,
}

impl Cache {
    /// Forgets the glass, which has another color now.
    pub(crate) fn repaint_glass(&mut self) {
        self.islands.clear();
    }

    /// Forgets what the last frame did not use.
    pub(crate) fn sweep(&mut self) {
        self.texts.retain(|_, (_, used)| std::mem::take(used));
        self.widths.get_mut().retain(|_, (_, used)| std::mem::take(used));
        self.images.retain(|_, (_, used)| std::mem::take(used));
        self.islands.retain(|_, (_, used)| std::mem::take(used));
    }
}

/// A finished background, and the key it was drawn for.
pub(crate) type Baked = RefCell<Option<(u64, Rc<Packed>)>>;

/// A place that reacts to the mouse.
pub struct Zone<Id> {
    pub area: Rect,
    pub id: Id,
}

/// How a zone is being used right now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Touch {
    pub hovered: bool,
    pub pressed: bool,
}

/// How far the middle of a capital letter is below the middle of its line, as a share of the
/// line. Words stand that much higher, so they are level with the symbols next to them.
const LETTERS: f32 = 0.049;

pub struct Painter<'a, Id> {
    pub(crate) canvas: Recorder<'a>,
    pub(crate) text: &'a Text,
    pub(crate) cache: &'a mut Cache,
    pub(crate) zones: &'a mut Vec<Zone<Id>>,
    pub(crate) hovered: Option<&'a Id>,
    pub(crate) pressed: Option<&'a Id>,
    pub(crate) scale: f32,
    pub(crate) size: (f32, f32),
    /// What lies behind the content: glass and shadow.
    pub(crate) glass: Option<&'a Rc<Packed>>,
    pub(crate) baked: Option<&'a Baked>,
    /// The top left corner of the content on the screen.
    pub(crate) corner: (i32, i32),
    pub(crate) motion: &'a mut Motion,
    pub(crate) pointer: Option<(f32, f32)>,
    /// For screen readers, if there is one.
    pub(crate) notes: Option<&'a mut Notes>,
}

impl<Id: Clone + PartialEq + Hash> Painter<'_, Id> {
    /// The whole window.
    pub fn area(&self) -> Rect {
        rect(0.0, 0.0, self.size.0, self.size.1)
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn typesetter(&self) -> &Text {
        self.text
    }

    /// Makes `area` react to the mouse. Later zones lie above earlier ones.
    pub fn zone(&mut self, area: Rect, id: Id) -> Touch {
        let touch = Touch {
            hovered: self.hovered == Some(&id),
            pressed: self.pressed == Some(&id) && self.hovered == Some(&id),
        };
        let clip = self.canvas.clip();
        let visible = rect(
            clip.left as f32 / self.scale,
            clip.top as f32 / self.scale,
            (clip.right - clip.left) as f32 / self.scale,
            (clip.bottom - clip.top) as f32 / self.scale,
        );
        let area = area.intersect(&visible);
        if !area.is_empty() {
            self.zones.push(Zone { area, id });
        }
        touch
    }

    /// Whether the mouse button went down there and is still held, wherever the pointer is.
    pub fn is_held(&self, id: &Id) -> bool {
        self.pressed == Some(id)
    }

    /// A zone that lights up under the pointer.
    pub fn button(&mut self, area: Rect, radius: f32, id: Id) -> Touch {
        let name = motion::key(("button", &id));
        let touch = self.zone(area, id);
        let target = match touch {
            Touch { pressed: true, .. } => 0.55,
            Touch { hovered: true, .. } => 1.0,
            _ => 0.0,
        };
        let light = self.motion.value(name, 0.0, target, Feel::SNAPPY);
        // Gives way a little when pressed.
        let press = if touch.pressed { 1.0 } else { 0.0 };
        let press = self.motion.value(name ^ 1, 0.0, press, Feel::BOUNCY);
        let give = (area.w.min(area.h) * 0.04).min(2.0) * press;
        self.glass(area.inset(give, give), radius, light);
        touch
    }

    /// Words or a symbol that can be pressed, with nothing behind them. Returns the color to draw
    /// them in: `color`, and the accent color under the pointer.
    pub fn plain(&mut self, area: Rect, id: Id, color: Color) -> Color {
        let name = motion::key(("plain", &id));
        let touch = self.zone(area, id);
        let light = f32::from(touch.hovered);
        let light = self.motion.value(name, 0.0, light, Feel::SNAPPY).clamp(0.0, 1.0);
        let lit = if color == theme::accent() { theme::text() } else { theme::accent() };
        let color = theme::blend(color, lit, light);
        if touch.pressed { color.alpha(0.6) } else { color }
    }

    pub fn fill(&mut self, area: Rect, radius: f32, color: Color) {
        let radius = rounded(area, radius);
        self.canvas.fill(area.to_pixels(self.scale), radius * self.scale, color);
    }

    /// Filled from one color at the top to another at the bottom.
    pub fn shade(&mut self, area: Rect, radius: f32, top: Color, bottom: Color) {
        let rows = (area.h * self.scale).ceil().max(1.0);
        for row in 0..rows as usize {
            let share = (row as f32 + 0.5) / rows;
            let y = area.y + row as f32 / self.scale;
            let line = Rect { y, h: 1.0 / self.scale, ..area };
            let color = theme::blend(top, bottom, share);
            self.clipped(line, |p| p.fill(area, radius, color));
        }
    }

    /// A one pixel wide outline.
    pub fn stroke(&mut self, area: Rect, radius: f32, color: Color) {
        let radius = rounded(area, radius);
        let width = self.scale.round().max(1.0);
        self.canvas.stroke(area.to_pixels(self.scale), radius * self.scale, width, color);
    }

    /// A group of things on glass of its own.
    pub fn card(&mut self, area: Rect, radius: f32) {
        if theme::is_soft() {
            self.fill(area, radius, theme::surface());
            self.stroke(area, radius, theme::line());
        } else if theme::is_clear() {
            self.glass(area, radius, 0.55);
        } else {
            self.tinted_glass(area, radius, theme::surface().alpha(0.5), 1.0);
        }
    }

    /// Where lists lie and where one types: deeper than the window. `depth` from 0 to 1.
    pub fn well(&mut self, area: Rect, radius: f32, depth: f32) {
        self.fill(area, radius, theme::well(depth));
        if theme::is_soft() {
            self.stroke(area, radius, theme::line());
        }
    }

    /// A card or a button that waits: `strength` says how much it stands out.
    pub fn raised(&mut self, area: Rect, radius: f32, strength: f32) {
        if !theme::is_soft() {
            return self.glass(area, radius, strength);
        }
        self.fill(area, radius, theme::surface());
        self.glass(area, radius, (strength - 0.6).max(0.0) * 2.0);
        self.stroke(area, radius, theme::line());
    }

    pub fn divider(&mut self, x: f32, y: f32, width: f32) {
        let mut line = rect(x, y, width, 0.0).to_pixels(self.scale);
        line.bottom = line.top + self.scale.round().max(1.0) as i32;
        self.canvas.fill(line, 0.0, theme::line());
    }

    pub fn line(&mut self, from: (f32, f32), to: (f32, f32), width: f32, color: Color) {
        let px = |(x, y): (f32, f32)| (x * self.scale, y * self.scale);
        self.canvas.line(px(from), px(to), width * self.scale, color);
    }

    /// One pixel column of a curve that covers `top` to `bottom`.
    pub fn trace(&mut self, x: f32, top: f32, bottom: f32, color: Color) {
        let x = (x * self.scale).round() as i32;
        self.canvas.trace(x, top * self.scale, bottom * self.scale, color);
    }

    /// Draws only inside `area` until `body` returns.
    pub fn clipped<R>(&mut self, area: Rect, body: impl FnOnce(&mut Self) -> R) -> R {
        let before = self.canvas.clip();
        let area = area.to_pixels(self.scale);
        self.canvas.set_clip(RECT {
            left: before.left.max(area.left),
            top: before.top.max(area.top),
            right: before.right.min(area.right).max(before.left.max(area.left)),
            bottom: before.bottom.min(area.bottom).max(before.top.max(area.top)),
        });
        let result = body(self);
        self.canvas.set_clip(before);
        result
    }

    fn mask(
        &mut self,
        text: &str,
        kind: Type,
        width: f32,
        lines: usize,
        align: Align,
        glow: usize,
    ) -> Option<Rc<Mask>> {
        // On one line there is nothing to center.
        let middle = lines > 1 && matches!(align, Align::Center);
        let limit = (width * self.scale).floor().max(1.0);
        let size = (kind.size * self.scale * 8.0) as u32;
        let key = (
            text.to_owned(),
            size,
            limit as i32,
            kind.family_index(),
            kind.weight(),
            lines,
            middle,
            glow,
        );
        if let Some((mask, used)) = self.cache.texts.get_mut(&key) {
            *used = true;
            return Some(Rc::clone(mask));
        }
        if glow > 0 {
            let soft = Rc::new(self.mask(text, kind, width, lines, align, 0)?.blurred(glow));
            self.cache.texts.insert(key, (Rc::clone(&soft), true));
            return Some(soft);
        }
        let mask = if kind.is_words() {
            self.text.render(text, kind, self.scale, limit, lines, middle)
        } else {
            self.text.symbol(text, kind, self.scale)
        };
        let mask =
            mask.inspect_err(|error| tracing::warn!(%error, "could not lay out text")).ok()?;
        let mask = Rc::new(mask);
        self.cache.texts.insert(key, (Rc::clone(&mask), true));
        Some(mask)
    }

    /// One line, vertically centered in `area`, shortened with an ellipsis if necessary.
    /// Returns the width it took.
    pub fn label(&mut self, area: Rect, text: &str, kind: Type, color: Color, align: Align) -> f32 {
        self.paragraph(area, text, kind, color, align, 1)
    }

    /// Up to `lines` lines, vertically centered in `area`.
    pub fn paragraph(
        &mut self,
        area: Rect,
        text: &str,
        kind: Type,
        color: Color,
        align: Align,
        lines: usize,
    ) -> f32 {
        if text.is_empty() || area.is_empty() {
            return 0.0;
        }
        if kind.is_words()
            && let Some(notes) = &mut self.notes
        {
            notes.text(area, text);
        }
        let Some(mask) = self.mask(text, kind, area.w, lines, align, 0) else { return 0.0 };
        let (left, width) = (area.x * self.scale, area.w * self.scale);
        let x = match align {
            Align::Left => left,
            Align::Center => left + (width - mask.text_width) / 2.0,
            Align::Right => left + width - mask.text_width,
        };
        let mut y = area.y * self.scale + (area.h * self.scale - mask.text_height) / 2.0;
        if kind.is_words() && lines == 1 {
            y -= mask.text_height * LETTERS;
        }
        self.canvas.mask(x.round() as i32 + mask.left, y.round() as i32 + mask.top, &mask, color);
        mask.text_width / self.scale
    }

    /// A soft dark glow in the shape of a text, for one that stands on a picture. Takes the same
    /// places as [`Self::paragraph`].
    pub fn glow_behind(&mut self, area: Rect, text: &str, kind: Type, color: Color, lines: usize) {
        if text.is_empty() || area.is_empty() {
            return;
        }
        let reach = (2.6 * self.scale).round().max(1.0) as usize;
        let soft = self.mask(text, kind, area.w, lines, Align::Center, reach);
        let Some(soft) = soft else { return };
        let x = area.x * self.scale + (area.w * self.scale - soft.text_width) / 2.0;
        let mut y = area.y * self.scale + (area.h * self.scale - soft.text_height) / 2.0;
        if lines == 1 {
            y -= soft.text_height * LETTERS;
        }
        let place = (x.round() as i32 + soft.left, y.round() as i32 + soft.top);
        self.canvas.mask(place.0, place.1, &soft, color);
    }

    /// An existing layout, vertically centered in `area`, starting at `x`.
    pub(crate) fn layout(&mut self, x: f32, area: Rect, layout: &IDWriteTextLayout, color: Color) {
        let Ok(mask) = self.text.rasterize(layout) else { return };
        let y = area.y * self.scale + (area.h * self.scale - mask.text_height) / 2.0
            - mask.text_height * LETTERS;
        let (x, y) = ((x * self.scale).round() as i32, y.round() as i32);
        let place = (x + mask.left, y + mask.top);
        self.canvas.mask(place.0, place.1, &Rc::new(mask), color);
    }

    /// A symbol of Segoe Fluent Icons in the middle of `area`.
    pub fn glyph(&mut self, area: Rect, symbol: char, size: f32, color: Color) {
        let mut buffer = [0; 4];
        let text = symbol.encode_utf8(&mut buffer);
        if let Some(notes) = &mut self.notes {
            notes.sign(area, symbol);
        }
        // Never cut: the area only says where the middle is.
        let area = area.middle(size * 3.0, area.h);
        self.label(area, text, Type::icons(size), color, Align::Center);
    }

    pub fn text_width(&self, text: &str, kind: Type) -> f32 {
        let size = (kind.size * self.scale * 8.0) as u32;
        let key = (text.to_owned(), size, kind.family_index(), kind.weight());
        let mut widths = self.cache.widths.borrow_mut();
        let known =
            widths.entry(key).or_insert_with(|| (self.text.width(text, kind, self.scale), true));
        known.1 = true;
        known.0
    }

    /// Draws a picture as large as fits into `area`, resampled once and on whole pixels.
    pub fn icon(&mut self, area: Rect, icon: &Icon, opacity: f32) {
        let size = (area.w.min(area.h) * self.scale).round() as i32;
        if size <= 0 {
            return;
        }
        let image = match self.cache.images.get_mut(&(icon.id, size)) {
            Some((image, used)) => {
                *used = true;
                Rc::clone(image)
            }
            None => {
                let (width, height) = icon.image.fitted(size as usize);
                // A small picture stays small instead of getting blurry.
                let image = if icon.image.width.max(icon.image.height) * 2 < size as usize {
                    icon.image.as_ref().clone()
                } else {
                    icon.image.resize(width, height)
                };
                let image = Rc::new(image);
                self.cache.images.insert((icon.id, size), (Rc::clone(&image), true));
                image
            }
        };
        let (x, y) = area.center();
        let x = (x * self.scale - image.width as f32 / 2.0).round() as i32;
        let y = (y * self.scale - image.height as f32 / 2.0).round() as i32;
        self.canvas.image(x, y, &image, opacity);
    }

    /// Draws a picture that has its final size already, in the middle of `area`. Draws it in every
    /// frame, so it is for pictures that change with every frame.
    pub fn picture(&mut self, area: Rect, image: &Image, opacity: f32) {
        let (x, y) = area.center();
        let x = (x * self.scale - image.width as f32 / 2.0).round() as i32;
        let y = (y * self.scale - image.height as f32 / 2.0).round() as i32;
        self.canvas.image_now(x, y, image, opacity);
    }

    /// The glass of the window. Comes first in every frame.
    pub fn background(&mut self) {
        match self.glass.filter(|glass| !glass.is_empty()) {
            Some(glass) => self.canvas.paste(glass),
            // As good as invisible, but Windows lets the mouse through where nothing is at all.
            None => self.canvas.wipe(0x0100_0000),
        }
    }

    /// The glass together with large panes on it that rarely change. Draws those only when `key`
    /// or the window is new.
    pub fn background_with(&mut self, key: impl Hash, panes: impl FnOnce(&mut Self)) {
        let key = motion::key(key);
        if let Some(baked) = self.baked
            && let Some((known, pixels)) = &*baked.borrow()
            && *known == key
        {
            return self.canvas.paste(pixels);
        }
        self.background();
        panes(self);
        if let Some(baked) = self.baked {
            let glass = self.glass.map(Rc::as_ref);
            let packed = self.canvas.bake(|pixels| Packed::like(glass, pixels));
            baked.replace(packed.map(|packed| (key, packed)));
        }
    }

    /// A piece of glass of its own, floating over the wallpaper. For windows without a
    /// background.
    pub fn island(&mut self, area: Rect) {
        let RECT { left, top, right, bottom } = area.to_pixels(self.scale);
        if right <= left || bottom <= top {
            return;
        }
        let margin = (glass::ISLAND_SHADOW * self.scale).ceil() as i32;
        let (x, y) = (self.corner.0 + left, self.corner.1 + top);
        let place = RECT { left: x, top: y, right: x + right - left, bottom: y + bottom - top };
        let key = [place.left, place.top, place.right, place.bottom];
        let image = match self.cache.islands.get_mut(&key) {
            Some((image, used)) => {
                *used = true;
                Rc::clone(image)
            }
            None => {
                let (w, h) = (right - left, bottom - top);
                let (width, height) = ((w + 2 * margin) as usize, (h + 2 * margin) as usize);
                let mut pixels = vec![0; width * height];
                let middle = POINT { x: x + w / 2, y: y + h / 2 };
                let backdrop = backdrop::desktop(Screen::at(middle).rect);
                let glass = Edge::Dock.glass(&backdrop, place, self.scale);
                let inside =
                    RECT { left: margin, top: margin, right: margin + w, bottom: margin + h };
                let origin = (x - margin, y - margin);
                liquid::render(&mut pixels, width, inside, origin, &backdrop, &glass);
                let image = Rc::new(Image::new(width, height, pixels));
                self.cache.islands.insert(key, (Rc::clone(&image), true));
                image
            }
        };
        self.canvas.image(left - margin, top - margin, &image, 1.0);
    }

    /// A piece of glass on the glass, for things that are selected, held or grouped.
    pub fn glass(&mut self, area: Rect, radius: f32, strength: f32) {
        if theme::is_soft() {
            self.fill(area, radius, theme::highlight().alpha(0.075 * strength.clamp(0.0, 1.2)));
        } else {
            self.tinted_glass(area, radius, theme::piece(), strength);
        }
    }

    pub fn tinted_glass(&mut self, area: Rect, radius: f32, color: Color, strength: f32) {
        if theme::is_soft() {
            let color = color.alpha(color.opacity() * strength.clamp(0.0, 1.0));
            return self.fill(area, radius, color);
        }
        let radius = rounded(area, radius);
        self.canvas.pill(area.to_pixels(self.scale), radius * self.scale, color, strength);
    }

    // Movement.

    /// Follows `target` like a spring. `name` tells it apart from other values of the window.
    /// Appears where it belongs.
    pub fn spring(&mut self, name: impl Hash, target: f32, feel: Feel) -> f32 {
        self.spring_from(name, target, target, feel)
    }

    /// The same, but moves in from `start` when it is new.
    pub fn spring_from(&mut self, name: impl Hash, start: f32, target: f32, feel: Feel) -> f32 {
        self.motion.value(motion::key(name), start, target, feel)
    }

    /// Pushes a spring that rests at 0. It has to be asked for in the same frame.
    pub fn kick(&mut self, name: impl Hash, velocity: f32) {
        self.motion.kick(motion::key(name), velocity);
    }

    /// How fast a spring is moving, for things that stretch on their way.
    pub fn velocity(&self, name: impl Hash) -> f32 {
        self.motion.velocity(motion::key(name))
    }

    /// A rectangle that glides from place to place and stretches a little while it does.
    pub fn glide(&mut self, name: impl Hash + Copy, target: Rect) -> Rect {
        let feel = Feel::SMOOTH;
        let x = self.spring((name, "x"), target.x, feel);
        let y = self.spring((name, "y"), target.y, feel);
        let w = self.spring((name, "w"), target.w, feel);
        let h = self.spring((name, "h"), target.h, feel);
        let stretch = |velocity: f32| (velocity.abs() * 0.012).min(14.0);
        let (wide, tall) =
            (stretch(self.velocity((name, "x"))), stretch(self.velocity((name, "y"))));
        rect(x - wide / 2.0, y - tall / 2.0, w + wide, h + tall)
    }

    /// Where the pointer is, if it is over the window.
    pub fn pointer(&self) -> Option<(f32, f32)> {
        self.pointer
    }

    /// Draws `body` with this opacity.
    pub fn faded<R>(&mut self, opacity: f32, body: impl FnOnce(&mut Self) -> R) -> R {
        let before = self.canvas.opacity();
        self.canvas.set_opacity(before * opacity);
        let result = body(self);
        self.canvas.set_opacity(before);
        result
    }

    /// What one holds of a slider. `held` from 0 to 1.
    pub fn knob(&mut self, area: Rect, held: f32) {
        let held = held.clamp(0.0, 1.0);
        if theme::is_soft() {
            // The accent color with a ring of the surface around it, larger in the hand.
            let size = area.h.min(area.w);
            let area = area.middle(size, size);
            self.fill(area, size / 2.0, theme::blend(theme::background(), theme::surface(), 0.8));
            self.stroke(area, size / 2.0, theme::line());
            let dot = size * (0.52 + 0.14 * held);
            return self.fill(area.middle(dot, dot), dot / 2.0, theme::accent());
        }
        self.fill(area, area.h / 2.0, Color::WHITE.alpha(1.0 - 0.45 * held));
        self.glass(area, area.h / 2.0, 1.0);
    }

    /// A switch that slides.
    pub fn switch(&mut self, area: Rect, on: bool, id: Id) {
        let area = area.middle(42.0, 24.0);
        let slide = self.spring(("switch", &id), f32::from(on), Feel::BOUNCY);
        self.zone(area, id);
        let on = slide.clamp(0.0, 1.0);
        if theme::is_soft() {
            // Empty with a line around it, or full.
            self.fill(area, 12.0, theme::well(0.3));
            self.stroke(area, 12.0, theme::faint());
            self.fill(area, 12.0, theme::accent().alpha(on));
            let size = 12.0 + 3.0 * on;
            let x = area.x + 12.0 + slide * 18.0;
            let knob = rect(x - size / 2.0, area.center().1 - size / 2.0, size, size);
            let color = theme::blend(theme::muted(), theme::on_accent(), on);
            return self.fill(knob, size / 2.0, color);
        }
        self.glass(area, 12.0, 1.0);
        self.tinted_glass(area, 12.0, theme::accent().alpha(0.85), on);
        let knob = rect(area.x + 3.0 + slide * 18.0, area.y + 3.0, 18.0, 18.0);
        self.fill(knob, 9.0, Color::WHITE);
    }

    /// A scroll bar along the right edge of `area`. `Id` makes it draggable.
    pub fn scroll_bar(&mut self, area: Rect, offset: f32, content: f32, id: Id) {
        let Some(thumb) = scroll_thumb(area, offset, content) else { return };
        let touch = self.zone(rect(area.right() - 12.0, area.y, 12.0, area.h), id.clone());
        let wide = touch.hovered || self.pressed == Some(&id);
        let width = self.spring(("bar", &id), if wide { 7.0 } else { 3.0 }, Feel::SNAPPY);
        let thumb = rect(area.right() - 3.0 - width, thumb.y, width, thumb.h);
        self.fill(thumb, width / 2.0, if wide { theme::muted() } else { theme::disabled() });
    }
}

/// The corners of the chosen design. Round things such as knobs and thin lines stay round.
fn rounded(area: Rect, radius: f32) -> f32 {
    let thin = area.w.min(area.h);
    let whole = radius >= thin / 2.0 - 0.6;
    if whole && (thin <= 26.0 || (area.w - area.h).abs() < 1.5) {
        radius
    } else {
        theme::round(radius)
    }
}

/// Where the thumb of a scroll bar is. `None` if everything fits.
pub fn scroll_thumb(area: Rect, offset: f32, content: f32) -> Option<Rect> {
    let range = content - area.h;
    if range <= 0.5 || area.h <= 0.0 {
        return None;
    }
    let track = area.inset(0.0, 3.0);
    let height = (track.h * area.h / content).max(28.0).min(track.h);
    let y = track.y + (track.h - height) * (offset / range).clamp(0.0, 1.0);
    Some(rect(area.right() - 8.0, y, 8.0, height))
}

/// The offset that puts the middle of the thumb at `y`.
pub fn scroll_offset(area: Rect, y: f32, content: f32) -> f32 {
    let Some(thumb) = scroll_thumb(area, 0.0, content) else { return 0.0 };
    let track = area.inset(0.0, 3.0);
    let share = (y - track.y - thumb.h / 2.0) / (track.h - thumb.h).max(1.0);
    share.clamp(0.0, 1.0) * (content - area.h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_bars_reach_both_ends() {
        let area = rect(0.0, 10.0, 100.0, 200.0);
        assert!(scroll_thumb(area, 0.0, 150.0).is_none());
        let end = scroll_thumb(area, 800.0, 1000.0).unwrap();
        assert!((end.bottom() - (area.bottom() - 3.0)).abs() < 0.01);
        assert_eq!(scroll_offset(area, 0.0, 1000.0), 0.0);
        assert_eq!(scroll_offset(area, 500.0, 1000.0), 800.0);
    }
}
