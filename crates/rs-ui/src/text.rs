//! Text through DirectWrite: shaping, right-to-left, fallback fonts and ellipsis are its own.
//! The result is a mask of coverage values that [`crate::canvas`] colors in. Nothing here uses
//! the graphics card.

use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::c_void,
    rc::Rc,
    sync::{Arc, Mutex},
};

use windows::{
    Win32::{
        Foundation::{E_POINTER, RECT},
        Graphics::DirectWrite::{
            DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_AXIS_TAG, DWRITE_FONT_AXIS_VALUE,
            DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
            DWRITE_GLYPH_RUN, DWRITE_GLYPH_RUN_DESCRIPTION, DWRITE_GRID_FIT_MODE_DISABLED,
            DWRITE_HIT_TEST_METRICS, DWRITE_MATRIX, DWRITE_MEASURING_MODE,
            DWRITE_MEASURING_MODE_NATURAL, DWRITE_READING_DIRECTION_RIGHT_TO_LEFT,
            DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC, DWRITE_STRIKETHROUGH,
            DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE,
            DWRITE_TEXT_METRICS, DWRITE_TEXTURE_ALIASED_1x1, DWRITE_TRIMMING,
            DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_UNDERLINE, DWRITE_WORD_WRAPPING_NO_WRAP,
            DWRITE_WORD_WRAPPING_WRAP, DWriteCreateFactory, IDWriteFactory2, IDWriteFactory6,
            IDWriteFontCollection, IDWriteInlineObject, IDWritePixelSnapping_Impl,
            IDWriteTextFormat, IDWriteTextLayout, IDWriteTextRenderer, IDWriteTextRenderer_Impl,
        },
    },
    core::{BOOL, HSTRING, IUnknown, IUnknownImpl, Interface, Ref, Result, implement, w},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Family {
    Text,
    Display,
    Icons,
}

/// A font size in points and weight.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Type {
    family: Family,
    pub size: f32,
    weight: i32,
}

impl Type {
    pub const fn text(size: f32, weight: i32) -> Self {
        Self { family: Family::Text, size, weight }
    }

    pub const fn display(size: f32, weight: i32) -> Self {
        Self { family: Family::Display, size, weight }
    }

    /// Symbols of Segoe Fluent Icons.
    pub const fn icons(size: f32) -> Self {
        Self { family: Family::Icons, size, weight: 400 }
    }

    /// Not a sign.
    pub(crate) fn is_words(self) -> bool {
        self.family != Family::Icons
    }

    pub(crate) fn family_index(self) -> u8 {
        self.family as u8
    }

    pub(crate) fn weight(self) -> i32 {
        self.weight
    }

    fn key(self, scale: f32) -> FormatKey {
        // Sizes in eighths of a pixel, as an integer that can be hashed.
        (self.family, (self.size * scale * 8.0).round() as u32, self.weight)
    }
}

type FormatKey = (Family, u32, i32);

/// Rendered text. `left` and `top` say where the mask lies relative to the text's origin.
pub struct Mask {
    pub left: i32,
    pub top: i32,
    pub width: usize,
    pub height: usize,
    pub coverage: Vec<u8>,
    /// Size of the text itself, in pixels.
    pub text_width: f32,
    pub text_height: f32,
}

/// Symbols are drawn this many times larger first.
const FINE: usize = 4;

impl Mask {
    /// Spread by `reach` pixels in all directions, and strong enough to be seen.
    pub fn blurred(&self, reach: usize) -> Self {
        let (width, height) = (self.width + 4 * reach, self.height + 4 * reach);
        let mut light = vec![0.0f32; width * height];
        for (y, row) in self.coverage.chunks_exact(self.width).enumerate() {
            for (x, value) in row.iter().enumerate() {
                light[(y + 2 * reach) * width + x + 2 * reach] = f32::from(*value);
            }
        }
        // Twice the mean of the neighbors is close to a real blur.
        let spread = |light: &[f32], step: usize, count: usize| -> Vec<f32> {
            (0..light.len())
                .map(|at| {
                    let place = at / step % count;
                    let first = at - place.min(reach) * step;
                    let last = at + (count - 1 - place).min(reach) * step;
                    let sum: f32 = (first..=last).step_by(step).map(|near| light[near]).sum();
                    sum / (2 * reach + 1) as f32
                })
                .collect()
        };
        for _ in 0..2 {
            light = spread(&light, 1, width);
            light = spread(&light, width, height);
        }
        let coverage = light.iter().map(|value| (value * 2.6).min(255.0) as u8).collect();
        let (left, top) = (self.left - 2 * reach as i32, self.top - 2 * reach as i32);
        let (text_width, text_height) = (self.text_width, self.text_height);
        Self { left, top, width, height, coverage, text_width, text_height }
    }

    /// A symbol that is `more` pixels thicker on every side, with round corners, from one that is
    /// [`FINE`] times as large. What one sees of it is in the middle: symbols are not always in
    /// the middle of their own box.
    fn soft(large: &Mask, more: f32) -> Self {
        let reach = more * FINE as f32;
        let ring = reach.ceil() as i32 + 1;
        // How much of a point is covered by a disc around another one.
        let disc: Vec<(i32, i32, f32)> = (-ring..=ring)
            .flat_map(|y| (-ring..=ring).map(move |x| (x, y)))
            .map(|(x, y)| (x, y, (reach + 0.5 - (x as f32).hypot(y as f32)).clamp(0.0, 1.0)))
            .filter(|(.., share)| *share > 0.0)
            .collect();
        let (width, height) = (large.width + 2 * ring as usize, large.height + 2 * ring as usize);
        let mut thick = vec![0.0f32; width * height];
        let mut sides = (width, 0, height, 0);
        for (at, light) in large.coverage.iter().enumerate().filter(|(_, light)| **light > 0) {
            let (x, y) = (at % large.width, at / large.width);
            for &(dx, dy, share) in &disc {
                let (x, y) = ((x as i32 + ring + dx) as usize, (y as i32 + ring + dy) as usize);
                let value = f32::from(*light) * share;
                let place = &mut thick[y * width + x];
                *place = place.max(value);
                if value > 96.0 {
                    sides =
                        (sides.0.min(x), sides.1.max(x + 1), sides.2.min(y), sides.3.max(y + 1));
                }
            }
        }
        let fine = FINE as f32;
        let (text_width, text_height) = (large.text_width / fine, large.text_height / fine);
        let (left, right, top, bottom) = sides;
        if left >= right {
            let (width, height, coverage) = (1, 1, vec![0]);
            return Self { left: 0, top: 0, width, height, coverage, text_width, text_height };
        }
        // As large as needed, and odd or even like the box, so that the middle can be the same.
        let size = |from: usize, to: usize, whole: f32| {
            let needed = ((to - from) as f32 / fine).ceil() as usize + 2;
            needed + (needed + whole.round().max(0.0) as usize) % 2
        };
        let (w, h) = (size(left, right, text_width), size(top, bottom, text_height));
        let start = |from: usize, to: usize, count: usize| {
            ((from + to) as f32 / 2.0 - (count * FINE) as f32 / 2.0).round() as i32
        };
        let (x0, y0) = (start(left, right, w), start(top, bottom, h));
        let value = |x: i32, y: i32| {
            let inside = (0..width as i32).contains(&x) && (0..height as i32).contains(&y);
            if inside { thick[y as usize * width + x as usize] } else { 0.0 }
        };
        let coverage = (0..w * h)
            .map(|at| {
                let (x, y) = (x0 + (at % w * FINE) as i32, y0 + (at / w * FINE) as i32);
                let parts = (0..FINE * FINE)
                    .map(|part| value(x + (part % FINE) as i32, y + (part / FINE) as i32));
                (parts.sum::<f32>() / (FINE * FINE) as f32).round() as u8
            })
            .collect();
        let middle = |whole: f32, count: usize| ((whole - count as f32) / 2.0).round() as i32;
        let (left, top) = (middle(text_width, w), middle(text_height, h));
        Self { left, top, width: w, height: h, coverage, text_width, text_height }
    }
}

struct Shared {
    factory: IDWriteFactory2,
    families: [HSTRING; 3],
    formats: RefCell<HashMap<FormatKey, (IDWriteTextFormat, IDWriteInlineObject)>>,
    /// Whether there is a font with every weight.
    variable: bool,
}

/// Cheap to clone; one per thread is enough.
#[derive(Clone)]
pub struct Text(Rc<Shared>);

thread_local! {
    static CURRENT: RefCell<Option<Text>> = const { RefCell::new(None) };
}

impl Text {
    pub fn get() -> Result<Self> {
        CURRENT.with_borrow_mut(|current| {
            if let Some(text) = current {
                return Ok(text.clone());
            }
            let text = Self::new()?;
            *current = Some(text.clone());
            Ok(text)
        })
    }

    fn new() -> Result<Self> {
        // SAFETY: plain COM calls with valid arguments. The shared factory needs no COM
        // initialization and lives until the process ends.
        unsafe {
            let factory: IDWriteFactory2 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut fonts: Option<IDWriteFontCollection> = None;
            factory.GetSystemFontCollection(&mut fonts, false)?;
            let installed = |name: &str| {
                let (mut index, mut exists) = (0, BOOL::default());
                fonts.as_ref().is_some_and(|fonts| {
                    fonts.FindFamilyName(&HSTRING::from(name), &mut index, &mut exists).is_ok()
                }) && exists.as_bool()
            };
            let pick = |names: [&str; 2], last: &str| {
                HSTRING::from(names.into_iter().find(|name| installed(name)).unwrap_or(last))
            };
            let families = [
                pick(["Segoe UI Variable Text", "Segoe UI Variable"], "Segoe UI"),
                pick(["Segoe UI Variable Display", "Segoe UI Variable"], "Segoe UI"),
                pick(["Segoe Fluent Icons", "Segoe MDL2 Assets"], "Segoe UI Symbol"),
            ];
            let variable = installed("Segoe UI Variable Text") || installed("Segoe UI Variable");
            Ok(Self(Rc::new(Shared { factory, families, variable, formats: RefCell::default() })))
        }
    }

    /// With exactly this weight, which only a variable font has. The named ones jump from thin to
    /// bold. `None` on a Windows without it.
    fn variable(&self, kind: Type, size: f32) -> Option<IDWriteTextFormat> {
        if !self.0.variable || !kind.is_words() {
            return None;
        }
        let axis = |tag: &[u8; 4], value: f32| DWRITE_FONT_AXIS_VALUE {
            axisTag: DWRITE_FONT_AXIS_TAG(u32::from_le_bytes(*tag)),
            value,
        };
        let shape = if kind.family == Family::Display { 36.0 } else { 10.5 };
        let axes = [axis(b"wght", kind.weight as f32), axis(b"opsz", shape)];
        // SAFETY: the strings and the axes outlive the call.
        unsafe {
            let factory: IDWriteFactory6 = self.0.factory.cast().ok()?;
            let format = factory
                .CreateTextFormat(w!("Segoe UI Variable"), None, &axes, size, w!(""))
                .ok()?;
            format.cast().ok()
        }
    }

    fn format(&self, kind: Type, scale: f32) -> Result<(IDWriteTextFormat, IDWriteInlineObject)> {
        let key = kind.key(scale);
        if let Some(known) = self.0.formats.borrow().get(&key) {
            return Ok(known.clone());
        }
        let factory = &self.0.factory;
        // SAFETY: the strings outlive the calls.
        let created = unsafe {
            let variable = self.variable(kind, key.1 as f32 / 8.0);
            let format = match variable {
                Some(format) => format,
                None => factory.CreateTextFormat(
                    &self.0.families[kind.family as usize],
                    None,
                    DWRITE_FONT_WEIGHT(kind.weight),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    key.1 as f32 / 8.0,
                    w!(""),
                )?,
            };
            let ellipsis = factory.CreateEllipsisTrimmingSign(&format)?;
            (format, ellipsis)
        };
        self.0.formats.borrow_mut().insert(key, created.clone());
        Ok(created)
    }

    /// Lays out `text` in at most `width` pixels: on one line with an ellipsis, or wrapped.
    pub fn layout(
        &self,
        text: &[u16],
        kind: Type,
        scale: f32,
        width: f32,
        lines: usize,
    ) -> Result<IDWriteTextLayout> {
        let (format, ellipsis) = self.format(kind, scale)?;
        let height = kind.size * scale * 1.45 * lines as f32;
        // SAFETY: `text` is read during the call only; the other objects are reference counted.
        unsafe {
            let layout =
                self.0.factory.CreateTextLayout(text, &format, width.clamp(1.0, 1e6), height)?;
            layout.SetWordWrapping(if lines > 1 {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            })?;
            let trimming = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                ..Default::default()
            };
            layout.SetTrimming(&trimming, &ellipsis)?;
            if is_right_to_left(&String::from_utf16_lossy(text)) {
                // Read from the right, but placed like all other text at the left.
                layout.SetReadingDirection(DWRITE_READING_DIRECTION_RIGHT_TO_LEFT)?;
                layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)?;
            } else {
                layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
            }
            Ok(layout)
        }
    }

    /// The width of `text` on one line, in points.
    pub fn width(&self, text: &str, kind: Type, scale: f32) -> f32 {
        let units: Vec<u16> = text.encode_utf16().collect();
        self.layout(&units, kind, scale, 1e6, 1)
            .and_then(|layout| metrics(&layout))
            .map_or(0.0, |metrics| metrics.widthIncludingTrailingWhitespace / scale)
    }

    pub fn render(
        &self,
        text: &str,
        kind: Type,
        scale: f32,
        width: f32,
        lines: usize,
        middle: bool,
    ) -> Result<Mask> {
        let units: Vec<u16> = text.encode_utf16().collect();
        let layout = self.layout(&units, kind, scale, width, lines)?;
        if middle {
            // As wide as the longest line, so that the mask holds nothing else.
            let longest = metrics(&layout)?.width.ceil() + 1.0;
            // SAFETY: plain calls on a live layout.
            unsafe {
                layout.SetMaxWidth(longest)?;
                layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            }
        }
        self.rasterize(&layout)
    }

    /// A symbol, thicker and softer than the font has it, so that it is easy to see when small.
    pub fn symbol(&self, text: &str, kind: Type, scale: f32) -> Result<Mask> {
        let large = self.render(text, kind, scale * FINE as f32, 4000.0, 1, false)?;
        // The smallest ones are arrows and crosses, which have room for more.
        let more = if kind.size <= 11.0 { 0.5 } else { (kind.size * 0.024).clamp(0.38, 0.62) };
        let more = more * scale;
        Ok(Mask::soft(&large, more))
    }

    pub fn rasterize(&self, layout: &IDWriteTextLayout) -> Result<Mask> {
        let metrics = metrics(layout)?;
        // Glyphs may reach a little beyond their line.
        let margin = 3 + (metrics.height / 6.0) as i32;
        let width = (metrics.left + metrics.width).ceil() as i32 + 2 * margin;
        let height = metrics.height.ceil() as i32 + 2 * margin;
        let mask = Arc::new(Mutex::new(Mask {
            left: -margin,
            top: -margin,
            width: width.max(1) as usize,
            height: height.max(1) as usize,
            coverage: vec![0; (width.max(1) * height.max(1)) as usize],
            text_width: metrics.width,
            text_height: metrics.height,
        }));
        let renderer: IDWriteTextRenderer =
            Renderer { factory: self.0.factory.clone(), mask: Arc::clone(&mask) }.into();
        let origin = margin as f32;
        // SAFETY: the renderer is alive during the call and keeps no reference to the layout.
        unsafe { layout.Draw(None, &renderer, origin, origin)? };
        drop(renderer);
        Arc::into_inner(mask)
            .and_then(|mask| mask.into_inner().ok())
            .ok_or_else(|| E_POINTER.into())
    }
}

pub fn metrics(layout: &IDWriteTextLayout) -> Result<DWRITE_TEXT_METRICS> {
    let mut metrics = DWRITE_TEXT_METRICS::default();
    // SAFETY: `metrics` is a valid out-pointer.
    unsafe { layout.GetMetrics(&mut metrics)? };
    Ok(metrics)
}

/// Where the caret stands before character `position`, in pixels.
pub fn caret_x(layout: &IDWriteTextLayout, position: usize) -> f32 {
    let (mut x, mut y, mut hit) = (0.0, 0.0, DWRITE_HIT_TEST_METRICS::default());
    // SAFETY: all out-pointers are valid; positions past the end are clamped by DirectWrite.
    let _ = unsafe { layout.HitTestTextPosition(position as u32, false, &mut x, &mut y, &mut hit) };
    x
}

/// The character boundary closest to `x` pixels.
pub fn position_at(layout: &IDWriteTextLayout, x: f32) -> usize {
    let (mut trailing, mut inside) = (BOOL::default(), BOOL::default());
    let mut hit = DWRITE_HIT_TEST_METRICS::default();
    // SAFETY: all out-pointers are valid.
    let _ = unsafe { layout.HitTestPoint(x, 1.0, &mut trailing, &mut inside, &mut hit) };
    (hit.textPosition + if trailing.as_bool() { hit.length } else { 0 }) as usize
}

#[implement(IDWriteTextRenderer)]
struct Renderer {
    factory: IDWriteFactory2,
    mask: Arc<Mutex<Mask>>,
}

impl IDWritePixelSnapping_Impl for Renderer_Impl {
    fn IsPixelSnappingDisabled(&self, _: *const c_void) -> Result<BOOL> {
        Ok(false.into())
    }

    fn GetCurrentTransform(&self, _: *const c_void, transform: *mut DWRITE_MATRIX) -> Result<()> {
        // SAFETY: DirectWrite passes a valid out-pointer.
        unsafe { *transform = DWRITE_MATRIX { m11: 1.0, m22: 1.0, ..Default::default() } };
        Ok(())
    }

    fn GetPixelsPerDip(&self, _: *const c_void) -> Result<f32> {
        Ok(1.0)
    }
}

impl IDWriteTextRenderer_Impl for Renderer_Impl {
    fn DrawGlyphRun(
        &self,
        _: *const c_void,
        x: f32,
        y: f32,
        _: DWRITE_MEASURING_MODE,
        run: *const DWRITE_GLYPH_RUN,
        _: *const DWRITE_GLYPH_RUN_DESCRIPTION,
        _: Ref<IUnknown>,
    ) -> Result<()> {
        let kind = DWRITE_TEXTURE_ALIASED_1x1;
        // SAFETY: `run` is valid for the call, and the buffer has one byte per pixel of `bounds`.
        let (bounds, coverage) = unsafe {
            let analysis = self.factory.CreateGlyphRunAnalysis(
                run,
                None,
                DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
                DWRITE_MEASURING_MODE_NATURAL,
                // Keeps the round shapes of the letters instead of pulling them onto the pixels.
                DWRITE_GRID_FIT_MODE_DISABLED,
                DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE,
                x,
                y,
            )?;
            let bounds: RECT = analysis.GetAlphaTextureBounds(kind)?;
            let size = (bounds.right - bounds.left) * (bounds.bottom - bounds.top);
            if size <= 0 {
                return Ok(());
            }
            let mut coverage = vec![0u8; size as usize];
            analysis.CreateAlphaTexture(kind, &bounds, &mut coverage)?;
            (bounds, coverage)
        };
        let mut mask = self.mask.lock().map_err(|_| E_POINTER)?;
        let (width, height) = (mask.width as i32, mask.height as i32);
        let stride = (bounds.right - bounds.left) as usize;
        for (row, values) in coverage.chunks_exact(stride).enumerate() {
            let y = bounds.top + row as i32;
            if !(0..height).contains(&y) {
                continue;
            }
            for (column, &value) in values.iter().enumerate() {
                let x = bounds.left + column as i32;
                if value > 0 && (0..width).contains(&x) {
                    let target = &mut mask.coverage[(y * width + x) as usize];
                    *target = target.saturating_add(value);
                }
            }
        }
        Ok(())
    }

    fn DrawUnderline(
        &self,
        _: *const c_void,
        _: f32,
        _: f32,
        _: *const DWRITE_UNDERLINE,
        _: Ref<IUnknown>,
    ) -> Result<()> {
        Ok(())
    }

    fn DrawStrikethrough(
        &self,
        _: *const c_void,
        _: f32,
        _: f32,
        _: *const DWRITE_STRIKETHROUGH,
        _: Ref<IUnknown>,
    ) -> Result<()> {
        Ok(())
    }

    /// The ellipsis.
    fn DrawInlineObject(
        &self,
        _: *const c_void,
        x: f32,
        y: f32,
        object: Ref<IDWriteInlineObject>,
        sideways: BOOL,
        right_to_left: BOOL,
        _: Ref<IUnknown>,
    ) -> Result<()> {
        // The object draws through this renderer again.
        let renderer = self.to_interface::<IDWriteTextRenderer>();
        // SAFETY: both objects are alive during the call.
        unsafe {
            object.ok()?.Draw(
                None,
                &renderer,
                x,
                y,
                sideways.as_bool(),
                right_to_left.as_bool(),
                None,
            )
        }
    }
}

/// Decided by the first letter that has a direction, as in Unicode's rule P2.
pub fn is_right_to_left(text: &str) -> bool {
    text.chars()
        .find_map(|c| match c as u32 {
            0x0590..=0x08ff | 0xfb1d..=0xfdff | 0xfe70..=0xfeff => Some(true),
            _ if c.is_alphabetic() => Some(false),
            _ => None,
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::BODY;

    #[test]
    fn direction_of_mixed_text() {
        assert!(is_right_to_left("مرحبا Discord"));
        assert!(is_right_to_left("(3) العراق"));
        assert!(!is_right_to_left("Discord - عام"));
        assert!(!is_right_to_left("123"));
    }

    #[test]
    fn letters_have_soft_edges() {
        let mask = Text::get().unwrap().render("Sample", BODY, 1.0, 500.0, 1, false).unwrap();
        assert!(mask.coverage.iter().any(|&value| value > 200));
        assert!(mask.coverage.iter().any(|&value| (1..200).contains(&value)));
        assert!(mask.text_width > 20.0 && mask.text_width < 80.0, "{}", mask.text_width);
    }

    /// Connected letters are narrower than the same letters one by one.
    #[test]
    fn symbols_are_in_the_middle() {
        let text = Text::get().unwrap();
        // The tachometer of the startup page has all of its ink at the top.
        for symbol in ["\u{EC4A}", "\u{E70D}", "\u{E768}", "\u{EA86}"] {
            let mask = text.symbol(symbol, Type::icons(16.0), 1.0).unwrap();
            let rows: Vec<usize> = mask
                .coverage
                .chunks_exact(mask.width)
                .enumerate()
                .filter(|(_, row)| row.iter().any(|light| *light > 40))
                .map(|(y, _)| y)
                .collect();
            let middle = (rows[0] + rows[rows.len() - 1] + 1) as f32 / 2.0 + mask.top as f32;
            assert!((middle - mask.text_height / 2.0).abs() <= 0.5, "{symbol:?}: {middle}");
            // Thicker than in the font, but still made of lines.
            let ink =
                |mask: &Mask| mask.coverage.iter().map(|light| u32::from(*light)).sum::<u32>();
            let thin = text.render(symbol, Type::icons(16.0), 1.0, 100.0, 1, false).unwrap();
            let more = ink(&mask) as f32 / ink(&thin) as f32;
            assert!((1.15..2.2).contains(&more), "{symbol:?}: {more}");
        }
    }

    #[test]
    fn arabic_is_shaped() {
        let text = Text::get().unwrap();
        let word = text.width("بببب", BODY, 4.0);
        let apart = text.width("ب ب ب ب", BODY, 4.0) - 3.0 * text.width(" ", BODY, 4.0);
        assert!(word < apart * 0.8, "{word} {apart}");
    }

    #[test]
    fn long_text_is_cut_at_the_width() {
        for sample in ["a long title that does not fit", "عنوان طويل جدا لا يتسع له المكان ابدا"]
        {
            let mask = Text::get().unwrap().render(sample, BODY, 1.0, 60.0, 1, false).unwrap();
            assert!(mask.text_width <= 61.0, "{}", mask.text_width);
            assert!(mask.coverage.iter().any(|&value| value > 0));
        }
    }

    #[test]
    fn caret_positions_round_trip() {
        let units: Vec<u16> = "hello".encode_utf16().collect();
        let layout = Text::get().unwrap().layout(&units, BODY, 1.0, 1e6, 1).unwrap();
        for position in 0..=5 {
            assert_eq!(position_at(&layout, caret_x(&layout, position) + 0.1), position);
        }
    }
}
