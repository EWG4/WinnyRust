//! Live previews of a program's windows, above its button.
//!
//! DWM draws the pictures straight into our window: no copies, and nothing for us to repaint.

use std::{cell::RefCell, rc::Rc};

use rs_ipc::config::Edge;
use rs_ui::{
    geometry::{Rect, rect},
    image::Icon,
    motion::Feel,
    painter::{Align, Painter},
    theme,
    view::{Button, Input, View, ViewOptions, ViewWindow},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
    Graphics::{
        Dwm::{
            DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_VISIBLE,
            DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmUnregisterThumbnail,
            DwmUpdateThumbnailProperties,
        },
        Gdi::PtInRect,
    },
    UI::{
        Controls::WM_MOUSELEAVE,
        WindowsAndMessaging::{GetCursorPos, PostMessageW, WM_CLOSE},
    },
};

use crate::{
    marks::{self, Button as Extra},
    monitors::Monitor,
    peek::Peek,
};

/// In points.
const CARD_WIDTH: f32 = 248.0;
const MIN_CARD_WIDTH: f32 = 110.0;
const PICTURE_HEIGHT: f32 = 139.0;
const TITLE_HEIGHT: f32 = 36.0;
const PADDING: f32 = 8.0;
/// The row with the buttons of the program.
const BUTTONS_HEIGHT: f32 = 36.0;
const GAP_TO_BAR: f32 = 10.0;

#[derive(Debug, Clone, PartialEq)]
pub struct PreviewWindow {
    pub hwnd: HWND,
    pub title: String,
    pub buttons: Vec<Extra>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Activate(HWND),
    Close(HWND),
    Menu(HWND),
    /// The pointer is on the card of this window, or on none.
    Peek(Option<HWND>),
    /// A button of the program, and whether that closes the preview.
    Press(HWND, u32, bool),
}

/// A live picture of another window. Gone when dropped.
pub struct Thumbnail(isize);

impl Thumbnail {
    pub fn id(&self) -> isize {
        self.0
    }
}

impl Drop for Thumbnail {
    fn drop(&mut self) {
        // SAFETY: registered by us. Fails harmlessly if the source window is gone.
        let _ = unsafe { DwmUnregisterThumbnail(self.0) };
    }
}

struct Card {
    window: PreviewWindow,
    area: Rect,
}

impl Card {
    fn close(&self) -> Rect {
        rect(self.area.right() - 32.0, self.area.y + 5.0, 26.0, 26.0)
    }

    fn picture(&self) -> Rect {
        rect(
            self.area.x + PADDING,
            self.area.y + TITLE_HEIGHT,
            self.area.w - 2.0 * PADDING,
            PICTURE_HEIGHT,
        )
    }

    /// Those that can be seen, with their places.
    fn buttons(&self) -> impl Iterator<Item = (Rect, &Extra)> {
        let shown = || self.window.buttons.iter().filter(|button| button.visible);
        let width = 34.0f32.min((self.area.w - 2.0 * PADDING) / shown().count().max(1) as f32);
        let left = self.area.center().0 - width * shown().count() as f32 / 2.0;
        let top = self.area.y + TITLE_HEIGHT + PICTURE_HEIGHT + 5.0;
        shown().enumerate().map(move |(index, button)| {
            (
                rect(left + index as f32 * width + 1.0, top, width - 2.0, BUTTONS_HEIGHT - 4.0),
                button,
            )
        })
    }
}

/// The size of the popup and the place of every card in it.
fn layout(count: usize, max_width: f32, buttons: bool) -> ((f32, f32), Vec<Rect>) {
    const EDGE: f32 = 7.0;
    let count = count.max(1) as f32;
    let width = CARD_WIDTH.min((max_width - 2.0 * EDGE) / count).max(MIN_CARD_WIDTH);
    let row = if buttons { BUTTONS_HEIGHT } else { 0.0 };
    let height = TITLE_HEIGHT + PICTURE_HEIGHT + PADDING + row;
    let cards = (0..count as usize)
        .map(|index| rect(EDGE + index as f32 * width, EDGE, width, height))
        .collect();
    ((width * count + 2.0 * EDGE, height + 2.0 * EDGE), cards)
}

/// The largest rectangle with the shape of `source`, centered in `area`. Never enlarges.
fn fit(source: SIZE, area: RECT) -> RECT {
    let (width, height) = (area.right - area.left, area.bottom - area.top);
    let ratio = (width as f32 / source.cx.max(1) as f32)
        .min(height as f32 / source.cy.max(1) as f32)
        .min(1.0);
    let w = (source.cx as f32 * ratio) as i32;
    let h = (source.cy as f32 * ratio) as i32;
    let left = area.left + (width - w) / 2;
    let top = area.top + (height - h) / 2;
    RECT { left, top, right: left + w, bottom: top + h }
}

struct Cards {
    app: HWND,
    message: u32,
    cards: Vec<Card>,
    icon: Option<Icon>,
    actions: RefCell<Vec<Action>>,
}

pub struct Preview {
    // Released before the window they draw into.
    _thumbnails: Vec<Thumbnail>,
    peek: RefCell<Option<Peek>>,
    window: ViewWindow<Cards>,
    /// Identifies the button this belongs to.
    pub key: String,
    rect: RECT,
}

impl Preview {
    /// Shows the previews centered on `anchor`, the middle of the bar's inner edge. `message` is
    /// posted to `app` when there are actions or the pointer has left.
    #[expect(clippy::too_many_arguments)]
    pub fn show(
        app: HWND,
        message: u32,
        key: String,
        windows: Vec<PreviewWindow>,
        icon: Option<Icon>,
        monitor: &Monitor,
        anchor: POINT,
        bar: Edge,
    ) -> windows::core::Result<Self> {
        let screen = monitor.screen();
        let width = (monitor.rect.right - monitor.rect.left) as f32 / screen.scale;
        let buttons = windows.iter().any(|window| window.buttons.iter().any(|one| one.visible));
        let (size, places) = layout(windows.len(), width - 24.0, buttons);
        let place = screen.beside(anchor, size.0, size.1, bar, GAP_TO_BAR);
        let cards =
            windows.into_iter().zip(places).map(|(window, area)| Card { window, area }).collect();
        let view = Rc::new(Cards { app, message, cards, icon, actions: RefCell::default() });
        let options = ViewOptions::popup("rs-bar-preview", place, screen.scale).round(20.0);
        let window = ViewWindow::create(&options, Rc::clone(&view))?;
        let thumbnails = view
            .cards
            .iter()
            .filter_map(|card| {
                // Thumbnails count from the window, which has a shadow around the content.
                let margin = window.margin();
                let RECT { left, top, right, bottom } = card.picture().to_pixels(screen.scale);
                let area = RECT {
                    left: left + margin,
                    top: top + margin,
                    right: right + margin,
                    bottom: bottom + margin,
                };
                thumbnail(window.hwnd(), card.window.hwnd, area)
            })
            .collect();
        window.animate_in(bar == Edge::Top);
        window.show();
        Ok(Self { _thumbnails: thumbnails, peek: RefCell::default(), window, key, rect: place })
    }

    pub fn shows(&self, windows: &[PreviewWindow]) -> bool {
        self.window.view().cards.iter().map(|card| &card.window).eq(windows)
    }

    pub fn contains_pointer(&self) -> bool {
        let mut cursor = POINT::default();
        // SAFETY: both pointers are valid for the calls.
        unsafe { GetCursorPos(&mut cursor).is_ok() && PtInRect(&self.rect, cursor).as_bool() }
    }

    /// Shows this window at its real place, or none.
    pub fn peek(&self, source: Option<HWND>) {
        if self.peek.borrow().as_ref().map(|peek| peek.source) == source {
            return;
        }
        // The old one goes after the new one is up, so nothing flashes in between.
        let new = source.and_then(|source| Peek::show(source, self.window.hwnd()));
        drop(self.peek.replace(new));
    }

    pub fn is_peeking(&self) -> bool {
        self.peek.borrow().is_some()
    }

    /// The pictures go at once, the card fades.
    pub fn close(self) {
        let Self { _thumbnails: thumbnails, window, .. } = self;
        drop(thumbnails);
        window.fade_out();
    }

    pub fn take_actions(&self) -> Vec<Action> {
        self.window.view().actions.take()
    }
}

/// A picture that is not visible yet, and the size of what it shows.
pub fn register(popup: HWND, source: HWND) -> Option<(Thumbnail, SIZE)> {
    // SAFETY: `popup` is our live top-level window; the source may be stale and then fails.
    unsafe {
        let thumbnail = Thumbnail(DwmRegisterThumbnail(popup, source).ok()?);
        let size = DwmQueryThumbnailSourceSize(thumbnail.0).ok()?;
        Some((thumbnail, size))
    }
}

pub fn thumbnail(popup: HWND, source: HWND, area: RECT) -> Option<Thumbnail> {
    let (thumbnail, size) = register(popup, source)?;
    // SAFETY: the thumbnail is ours, and `properties` outlives the call.
    unsafe {
        let properties = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
            rcDestination: fit(size, area),
            opacity: 255,
            fVisible: true.into(),
            ..Default::default()
        };
        DwmUpdateThumbnailProperties(thumbnail.0, &properties).ok()?;
        Some(thumbnail)
    }
}

impl Cards {
    fn notify(&self) {
        // SAFETY: posting takes no pointers.
        let _ = unsafe { PostMessageW(Some(self.app), self.message, WPARAM(0), LPARAM(0)) };
    }
}

/// A card, and what on it.
type Id = (usize, Part);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Part {
    Window,
    Close,
    Button(u32),
}

impl View for Cards {
    type Id = Id;

    fn draw(&self, p: &mut Painter<'_, Id>) {
        p.background();
        for (index, card) in self.cards.iter().enumerate() {
            let touch = p.zone(card.area, (index, Part::Window));
            let close = p.zone(card.close(), (index, Part::Close));
            let hot = touch.hovered || close.hovered;
            let light = p.spring(("card", index), f32::from(hot), Feel::SNAPPY);
            p.glass(card.area.inset(1.0, 1.0), 14.0, light);
            let title = rect(card.area.x + 10.0, card.area.y, card.area.w - 20.0, TITLE_HEIGHT);
            if let Some(icon) = &self.icon {
                p.icon(rect(title.x, title.y, 16.0, title.h).middle(16.0, 16.0), icon, 1.0);
            }
            let text = title.skip_left(24.0).skip_right(if hot { 26.0 } else { 0.0 });
            p.label(text, &card.window.title, theme::CAPTION, theme::text(), Align::Left);
            if hot {
                if close.hovered {
                    p.fill(card.close(), 13.0, theme::danger());
                }
                let color = theme::text_on(theme::danger(), f32::from(close.hovered));
                p.glyph(card.close(), '\u{E8BB}', 9.0, color);
            }
            // Seen only where DWM has no picture: a window minimized since before we started.
            p.fill(card.picture(), 6.0, theme::surface());
            if let Some(icon) = &self.icon {
                p.icon(card.picture().middle(40.0, 40.0), icon, 1.0);
            }
            for (place, button) in card.buttons() {
                if button.enabled {
                    p.button(place, 10.0, (index, Part::Button(button.id)));
                }
                if let Some(icon) = &button.icon {
                    p.icon(place.middle(18.0, 18.0), icon, if button.enabled { 1.0 } else { 0.35 });
                }
            }
        }
    }

    fn input(&self, _: HWND, input: Input<Id>) {
        let (index, part, button) = match input {
            Input::Click { id: (index, part), button, .. } => (index, part, button),
            Input::Hover(id) => {
                let window = id.map(|(index, _)| self.cards[index].window.hwnd);
                self.actions.borrow_mut().push(Action::Peek(window));
                return self.notify();
            }
            _ => return,
        };
        let target = self.cards[index].window.hwnd;
        self.actions.borrow_mut().push(match (button, part) {
            (Button::Left, Part::Button(id)) => {
                marks::press(target, id);
                let mut known = self.cards[index].window.buttons.iter();
                let dismisses = known.any(|button| button.id == id && button.dismisses);
                Action::Press(target, id, dismisses)
            }
            (Button::Right, _) => Action::Menu(target),
            (Button::Left, Part::Window) => Action::Activate(target),
            (_, Part::Button(_)) => return,
            _ => Action::Close(target),
        });
        self.notify();
    }

    fn message(&self, _: HWND, msg: u32, _: WPARAM, _: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_MOUSELEAVE => {
                self.notify();
                None
            }
            WM_CLOSE => Some(LRESULT(0)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_windows_still_fit_the_screen() {
        for count in 1..=12 {
            let ((width, _), cards) = layout(count, 1904.0, count % 2 == 0);
            assert!(width <= 1904.5, "{count} windows are {width} wide");
            assert_eq!(cards.len(), count);
            assert!(cards[count - 1].right() < width);
        }
    }

    #[test]
    fn pictures_keep_their_shape() {
        let area = RECT { left: 10, top: 20, right: 210, bottom: 120 };
        let wide = fit(SIZE { cx: 1920, cy: 540 }, area);
        assert_eq!((wide.right - wide.left, wide.bottom - wide.top), (200, 56));
        let small = fit(SIZE { cx: 50, cy: 30 }, area);
        assert_eq!(small, RECT { left: 85, top: 55, right: 135, bottom: 85 });
    }
}
