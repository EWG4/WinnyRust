//! The name of what the pointer rests on, on a small card.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use rs_ipc::config::Edge;
use rs_ui::{
    geometry::rect,
    monitor::Screen,
    painter::{Align, Painter},
    text::Text,
    theme,
    view::{Input, View, ViewOptions, ViewWindow},
};
use windows::Win32::Foundation::{HWND, POINT};

const MAX_WIDTH: f32 = 420.0;
const LINE: f32 = 17.0;
const GAP: f32 = 10.0;

struct Card(String, usize);

impl View for Card {
    type Id = ();

    fn draw(&self, p: &mut Painter<'_, ()>) {
        p.background();
        let area = p.area().inset(10.0, 0.0);
        p.paragraph(
            rect(area.x, area.y, area.w + 2.0, area.h),
            &self.0,
            theme::CAPTION,
            theme::text(),
            Align::Left,
            self.1.max(2),
        );
    }

    fn input(&self, _: HWND, _: Input<()>) {}
}

#[derive(Default)]
pub struct Tooltip {
    window: RefCell<Option<ViewWindow<Card>>>,
    /// Counts changes, so a timer can tell whether its tip is still the one on screen.
    pub serial: Cell<u32>,
}

impl Tooltip {
    /// Shows `text` centered on `anchor`, next to a bar at `bar`.
    pub fn show(&self, text: &str, anchor: POINT, bar: Edge) {
        self.hide();
        let text = text.trim();
        let screen = Screen::at(anchor);
        let Ok(typesetter) = Text::get() else { return };
        let widest = text
            .lines()
            .map(|line| typesetter.width(line, theme::CAPTION, screen.scale))
            .fold(0.0, f32::max);
        if widest == 0.0 {
            return;
        }
        let width = widest.ceil().min(MAX_WIDTH);
        let lines: usize = text
            .lines()
            .map(|line| {
                let length = typesetter.width(line, theme::CAPTION, screen.scale);
                (length / width).ceil().max(1.0) as usize
            })
            .sum();
        let height = lines as f32 * LINE + 13.0;
        let place = screen.beside(anchor, width + 24.0, height, bar, GAP);
        let card = Rc::new(Card(text.to_owned(), lines));
        match ViewWindow::create(
            &ViewOptions::popup("rs-bar-tip", place, screen.scale).round(13.0),
            card,
        ) {
            Ok(window) => {
                window.animate_in(bar == Edge::Top);
                window.show();
                self.window.replace(Some(window));
            }
            Err(error) => tracing::warn!(%error, "no tooltip"),
        }
    }

    pub fn hide(&self) {
        self.serial.set(self.serial.get().wrapping_add(1));
        if let Some(old) = self.window.take() {
            old.fade_out();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Off screen, so running the tests shows nothing.
    #[test]
    fn shows_and_hides_any_text() {
        let tooltip = Tooltip::default();
        for text in ["Brave", "مرحبا", "two\nlines", &"long ".repeat(100)] {
            tooltip.show(text, POINT { x: -20_000, y: -20_000 }, Edge::Bottom);
            assert!(tooltip.window.borrow().is_some(), "{text}");
            tooltip.hide();
            assert!(tooltip.window.borrow().is_none());
        }
        tooltip.show(" ", POINT::default(), Edge::Bottom);
        assert!(tooltip.window.borrow().is_none());
    }
}
