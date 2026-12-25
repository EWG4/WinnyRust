//! The letters of everything right of the list of pages: larger and bolder than elsewhere, because
//! this window is read from a distance and at a glance.

use rs_ui::text::Type;

pub const SMALL: Type = Type::text(13.0, 680);
pub const CAPTION: Type = Type::text(14.0, 680);
pub const CAPTION_STRONG: Type = Type::text(14.0, 730);
pub const BODY: Type = Type::text(15.0, 670);
pub const STRONG: Type = Type::text(16.0, 730);
pub const SUBTITLE: Type = Type::display(21.0, 730);
pub const TITLE: Type = Type::display(32.0, 730);
