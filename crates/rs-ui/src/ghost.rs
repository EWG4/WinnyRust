//! What hangs on the pointer while something is dragged from one window to another.

use std::rc::Rc;

use windows::Win32::{
    Foundation::{POINT, RECT},
    UI::WindowsAndMessaging::WS_EX_TRANSPARENT,
};

use crate::{
    geometry::rect,
    glass::Edge,
    image::Icon,
    monitor::{Screen, cursor},
    painter::{Align, Painter},
    text::Text,
    theme,
    view::{Input, View, ViewOptions, ViewWindow},
};

const ICON: f32 = 18.0;
const HEIGHT: f32 = 38.0;
const WIDEST: f32 = 240.0;

struct Look {
    icon: Option<Icon>,
    /// Instead of an icon.
    glyph: char,
    text: String,
}

impl View for Look {
    type Id = ();

    fn draw(&self, p: &mut Painter<'_, ()>) {
        p.background();
        let area = p.area().inset(1.0, 1.0);
        let radius = area.h / 2.0;
        p.fill(area, radius, theme::sheet().alpha(0.94));
        p.stroke(area, radius, theme::accent().alpha(0.8));
        let place =
            if self.text.is_empty() { area } else { rect(area.x + 10.0, area.y, ICON, area.h) };
        match &self.icon {
            Some(icon) => p.icon(place.middle(ICON, ICON), icon, 1.0),
            None => p.glyph(place, self.glyph, 15.0, theme::text()),
        }
        let text = area.skip_left(36.0).skip_right(14.0);
        p.label(text, &self.text, theme::CAPTION, theme::text(), Align::Left);
    }

    fn input(&self, _: windows::Win32::Foundation::HWND, _: Input<()>) {}
}

/// Lets the mouse through, so that the window below can still be found.
pub struct Ghost {
    window: ViewWindow<Look>,
    size: (i32, i32),
}

impl Ghost {
    /// Shows an icon, or `glyph` if there is none, and a name that may be empty.
    pub fn new(icon: Option<Icon>, glyph: char, text: &str) -> windows::core::Result<Self> {
        let screen = Screen::at(cursor());
        let width = if text.is_empty() {
            HEIGHT
        } else {
            (Text::get()?.width(text, theme::CAPTION, screen.scale) + 54.0).min(WIDEST)
        };
        let size = (screen.px(width), screen.px(HEIGHT));
        let mut options = ViewOptions::popup("rs-ghost", place(size), screen.scale);
        options.edge = Edge::Clear;
        options.ex_style |= WS_EX_TRANSPARENT;
        let view = Look { icon, glyph, text: text.to_owned() };
        let window = ViewWindow::create(&options, Rc::new(view))?;
        window.show();
        Ok(Self { window, size })
    }

    pub fn follow(&self) {
        self.window.place(place(self.size));
    }
}

/// Around the pointer.
fn place((width, height): (i32, i32)) -> RECT {
    let POINT { x, y } = cursor();
    let (left, top) = (x - height / 2, y - height / 2);
    RECT { left, top, right: left + width, bottom: top + height }
}
