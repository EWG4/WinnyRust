//! Win+Z: ways to divide the screen. A click puts the active window there.

use std::rc::Rc;

use rs_ui::{
    geometry::{Rect, rect},
    painter::{Align, Painter},
    theme,
    view::{Input, View},
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};

use crate::flyouts::{Act, Owner, dismissal};

const THIRD: f32 = 1.0 / 3.0;

/// Shares of the work area.
const LAYOUTS: [&[Rect]; 6] = [
    &[rect(0.0, 0.0, 0.5, 1.0), rect(0.5, 0.0, 0.5, 1.0)],
    &[rect(0.0, 0.0, 0.6, 1.0), rect(0.6, 0.0, 0.4, 1.0)],
    &[rect(0.0, 0.0, THIRD, 1.0), rect(THIRD, 0.0, THIRD, 1.0), rect(2.0 * THIRD, 0.0, THIRD, 1.0)],
    &[rect(0.0, 0.0, 0.5, 1.0), rect(0.5, 0.0, 0.5, 0.5), rect(0.5, 0.5, 0.5, 0.5)],
    &[
        rect(0.0, 0.0, 0.5, 0.5),
        rect(0.5, 0.0, 0.5, 0.5),
        rect(0.0, 0.5, 0.5, 0.5),
        rect(0.5, 0.5, 0.5, 0.5),
    ],
    &[rect(0.0, 0.0, 0.25, 1.0), rect(0.25, 0.0, 0.5, 1.0), rect(0.75, 0.0, 0.25, 1.0)],
];

/// A layout and a part of it.
pub type Place = (usize, usize);

pub fn place_in((layout, part): Place, work: RECT) -> Option<RECT> {
    let share = LAYOUTS.get(layout)?.get(part)?;
    let (width, height) = ((work.right - work.left) as f32, (work.bottom - work.top) as f32);
    Some(RECT {
        left: work.left + (share.x * width).round() as i32,
        top: work.top + (share.y * height).round() as i32,
        right: work.left + (share.right() * width).round() as i32,
        bottom: work.top + (share.bottom() * height).round() as i32,
    })
}

pub struct Layouts(pub Rc<dyn Owner>);

impl Layouts {
    pub const WIDTH: f32 = 380.0;
    pub const HEIGHT: f32 = 224.0;
}

impl View for Layouts {
    type Id = Place;

    fn draw(&self, p: &mut Painter<'_, Place>) {
        p.background();
        let area = p.area();
        let title = rect(20.0, 12.0, area.w, 26.0);
        p.label(title, "Put the window here", theme::CAPTION, theme::muted(), Align::Left);
        for (index, parts) in LAYOUTS.iter().enumerate() {
            let (column, row) = ((index % 3) as f32, (index / 3) as f32);
            let card = rect(18.0 + column * 116.0, 44.0 + row * 84.0, 112.0, 74.0);
            for (part, share) in parts.iter().enumerate() {
                let place = rect(
                    card.x + share.x * card.w,
                    card.y + share.y * card.h,
                    share.w * card.w,
                    share.h * card.h,
                )
                .inset(2.0, 2.0);
                p.raised(place, 8.0, 0.7);
                let touch = p.zone(place, (index, part));
                let light = f32::from(touch.hovered);
                let light = p.spring((index, part), light, rs_ui::motion::Feel::SNAPPY);
                p.tinted_glass(place, 8.0, theme::accent().alpha(0.85), light.clamp(0.0, 1.0));
            }
        }
    }

    fn input(&self, _: HWND, input: Input<Place>) {
        if let Input::Click { id, .. } = input {
            self.0.act(Act::Arrange(id));
        }
    }

    fn outside(&self, _: HWND) {
        self.0.dismiss();
    }

    fn message(&self, _: HWND, msg: u32, w: WPARAM, _: LPARAM) -> Option<LRESULT> {
        dismissal(&*self.0, msg, w)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_layout_covers_the_screen_without_gaps() {
        let work = RECT { left: -1366, top: 5, right: 0, bottom: 773 };
        for (index, parts) in LAYOUTS.iter().enumerate() {
            let places: Vec<RECT> =
                (0..parts.len()).filter_map(|part| place_in((index, part), work)).collect();
            let area = |r: &RECT| i64::from(r.right - r.left) * i64::from(r.bottom - r.top);
            assert_eq!(places.iter().map(area).sum::<i64>(), area(&work), "layout {index}");
        }
        assert!(place_in((0, 9), work).is_none() && place_in((9, 0), work).is_none());
    }
}
