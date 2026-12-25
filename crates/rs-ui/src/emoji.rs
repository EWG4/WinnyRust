//! Emoji in color, as pictures. Everything else in the kit draws text in one color.

use std::{
    ffi::c_void,
    sync::{Arc, Mutex},
};

use windows::{
    Win32::{
        Foundation::{E_POINTER, RECT},
        Graphics::DirectWrite::{
            DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_WEIGHT_NORMAL, DWRITE_GLYPH_RUN, DWRITE_GLYPH_RUN_DESCRIPTION,
            DWRITE_GRID_FIT_MODE_DEFAULT, DWRITE_MATRIX, DWRITE_MEASURING_MODE,
            DWRITE_MEASURING_MODE_NATURAL, DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
            DWRITE_STRIKETHROUGH, DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE, DWRITE_TEXTURE_ALIASED_1x1,
            DWRITE_UNDERLINE, DWriteCreateFactory, IDWriteFactory2, IDWriteInlineObject,
            IDWritePixelSnapping_Impl, IDWriteTextRenderer, IDWriteTextRenderer_Impl,
        },
    },
    core::{BOOL, IUnknown, Ref, Result, implement, w},
};

use crate::{geometry::Color, image::Image};

/// One emoji, or whatever a few characters make, in a square of `size` pixels.
pub fn picture(text: &str, size: usize) -> Result<Image> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let pixels = Arc::new(Mutex::new(vec![0u32; size * size]));
    // SAFETY: plain COM calls with valid arguments; the renderer is alive during `Draw`.
    unsafe {
        let factory: IDWriteFactory2 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let format = factory.CreateTextFormat(
            w!("Segoe UI Emoji"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            // An emoji is a little wider than its font size.
            size as f32 * 0.72,
            w!(""),
        )?;
        let layout = factory.CreateTextLayout(&units, &format, 1e4, 1e4)?;
        let metrics = crate::text::metrics(&layout)?;
        let renderer: IDWriteTextRenderer =
            Renderer { factory, size, pixels: Arc::clone(&pixels) }.into();
        let at = |length: f32| (size as f32 - length) / 2.0;
        layout.Draw(None, &renderer, at(metrics.width), at(metrics.height))?;
    }
    let pixels = pixels.lock().map_err(|_| E_POINTER)?.clone();
    Ok(Image::new(size, size, pixels))
}

#[implement(IDWriteTextRenderer)]
struct Renderer {
    factory: IDWriteFactory2,
    size: usize,
    pixels: Arc<Mutex<Vec<u32>>>,
}

impl Renderer {
    fn paint(&self, run: *const DWRITE_GLYPH_RUN, x: f32, y: f32, color: Color) -> Result<()> {
        let kind = DWRITE_TEXTURE_ALIASED_1x1;
        // SAFETY: `run` is valid for the call, and the buffer has one byte per pixel of `bounds`.
        let (bounds, coverage) = unsafe {
            let analysis = self.factory.CreateGlyphRunAnalysis(
                run,
                None,
                DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
                DWRITE_MEASURING_MODE_NATURAL,
                DWRITE_GRID_FIT_MODE_DEFAULT,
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
        let mut pixels = self.pixels.lock().map_err(|_| E_POINTER)?;
        let stride = (bounds.right - bounds.left) as usize;
        let inside = 0..self.size as i32;
        for (index, &value) in coverage.iter().enumerate() {
            let (x, y) =
                (bounds.left + (index % stride) as i32, bounds.top + (index / stride) as i32);
            if value == 0 || !inside.contains(&x) || !inside.contains(&y) {
                continue;
            }
            let over = color.alpha(f32::from(value) / 255.0).premultiplied().to_be_bytes();
            let target = &mut pixels[y as usize * self.size + x as usize];
            let rest = 255 - u32::from(over[0]);
            let under = target.to_be_bytes();
            let mix = |index: usize| {
                (u32::from(over[index]) + (u32::from(under[index]) * rest + 127) / 255).min(255)
                    as u8
            };
            *target = u32::from_be_bytes([mix(0), mix(1), mix(2), mix(3)]);
        }
        Ok(())
    }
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
        mode: DWRITE_MEASURING_MODE,
        run: *const DWRITE_GLYPH_RUN,
        description: *const DWRITE_GLYPH_RUN_DESCRIPTION,
        _: Ref<IUnknown>,
    ) -> Result<()> {
        // SAFETY: the run and its description are valid during this call, and each layer until
        // the next one is asked for.
        unsafe {
            let layers =
                self.factory.TranslateColorGlyphRun(x, y, run, Some(description), mode, None, 0);
            // An error means that this glyph has no colors.
            let Ok(layers) = layers else { return self.paint(run, x, y, Color::WHITE) };
            while layers.MoveNext()?.as_bool() {
                let layer = &*layers.GetCurrentRun()?;
                let part = |value: f32| ((value * 255.0).round() as u32).min(255);
                let color = layer.runColor;
                let color = Color(
                    part(color.a) << 24 | part(color.r) << 16 | part(color.g) << 8 | part(color.b),
                );
                self.paint(&layer.glyphRun, layer.baselineOriginX, layer.baselineOriginY, color)?;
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

    fn DrawInlineObject(
        &self,
        _: *const c_void,
        _: f32,
        _: f32,
        _: Ref<IDWriteInlineObject>,
        _: BOOL,
        _: BOOL,
        _: Ref<IUnknown>,
    ) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emoji_have_colors() {
        let image = picture("😀", 32).unwrap();
        let yellow = image.pixels.iter().any(|pixel| {
            let [a, r, g, b] = pixel.to_be_bytes();
            a > 200 && r > 180 && g > 120 && b < 120
        });
        assert!(yellow);
        assert_eq!(image.pixels[0] >> 24, 0, "the corner is empty");
    }
}
