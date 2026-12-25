//! Shows the building blocks for a few seconds: `cargo run -p rs-ui --example gallery`.

use std::rc::Rc;

use rs_ui::{
    field::Field,
    geometry::rect,
    glass::Edge,
    painter::{Align, Painter},
    theme,
    view::{Input, View, ViewOptions, ViewWindow},
    window::run_message_loop,
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    UI::{
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
        WindowsAndMessaging::{PostQuitMessage, SetTimer, WM_TIMER},
    },
};

struct Card(Field);

impl View for Card {
    type Id = u32;

    fn draw(&self, p: &mut Painter<'_, u32>) {
        p.background();
        let area = p.area().inset(20.0, 16.0);
        p.label(
            rect(area.x, 16.0, area.w, 28.0),
            "Audio",
            theme::SUBTITLE,
            theme::text(),
            Align::Left,
        );
        p.label(
            rect(area.x, 44.0, area.w, 20.0),
            "Speakers (Realtek) 0123456789",
            theme::CAPTION,
            theme::muted(),
            Align::Left,
        );
        p.label(
            rect(area.x, 66.0, area.w, 24.0),
            "مرحبا بالعراق، شريط المهام الجديد",
            theme::BODY,
            theme::text(),
            Align::Left,
        );
        p.card(rect(area.x, 96.0, area.w, 36.0), 18.0);
        self.0.draw(p, rect(area.x + 12.0, 96.0, area.w - 24.0, 36.0), theme::BODY, "Search", true);
        for i in 0..4 {
            let cell = rect(area.x + i as f32 * 48.0, 142.0, 44.0, 40.0);
            p.glass(cell, 14.0, if i == 1 { 1.0 } else { 0.5 });
            p.glyph(cell, ['\u{E767}', '\u{E701}', '\u{E7E8}', '\u{E713}'][i], 16.0, theme::text());
        }
        p.fill(rect(area.x, 192.0, 16.0, 3.0), 1.5, theme::accent());
    }

    fn input(&self, _: HWND, _: Input<u32>) {}

    fn message(&self, _: HWND, msg: u32, _: WPARAM, _: LPARAM) -> Option<LRESULT> {
        if msg == WM_TIMER {
            // SAFETY: no pointers are passed.
            unsafe { PostQuitMessage(0) };
        }
        None
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // SAFETY: no window exists yet.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)? };
    // SAFETY: COM for the wallpaper.
    unsafe {
        windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        )
        .ok()?
    };
    let field = Field::default();
    field.set("rs-shell بحث");
    let area = RECT { left: 60, top: 60, right: 360, bottom: 270 };
    let card = ViewWindow::create(
        &ViewOptions::popup("gallery", area, 1.0).round(28.0),
        Rc::new(Card(field)),
    )?;
    card.animate_in(true);
    card.show();
    let area = RECT { left: 60, top: 1010, right: 1100, bottom: 1060 };
    let mut options = ViewOptions::popup("gallery", area, 1.0);
    options.edge = Edge::Dock;
    let flat = ViewWindow::create(&options, Rc::new(Card(Field::default())))?;
    flat.show();
    // SAFETY: a test of live previews on a layered window.
    unsafe {
        use windows::Win32::{Graphics::Dwm::*, UI::WindowsAndMessaging::GetForegroundWindow};
        let thumb = DwmRegisterThumbnail(card.hwnd(), GetForegroundWindow())?;
        let properties = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE,
            rcDestination: RECT { left: 180, top: 170, right: 310, bottom: 230 },
            fVisible: true.into(),
            ..Default::default()
        };
        DwmUpdateThumbnailProperties(thumb, &properties)?;
    }
    // SAFETY: our own window.
    unsafe { SetTimer(Some(card.hwnd()), 1, 4000, None) };
    run_message_loop()?;
    Ok(())
}
