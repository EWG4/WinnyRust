//! The parts of the file manager. The desktop uses some of them as well.

pub mod cards;
pub mod defaults;
pub mod dragdrop;
pub mod draw;
pub mod entry;
pub mod facts;
pub mod filter;
pub mod grid;
pub mod history;
pub mod holders;
pub mod newfiles;
mod office;
pub mod ops;
pub mod others;
pub mod peek;
pub mod places;
pub mod shellmenu;
pub mod shellspace;
pub mod state;
pub mod tab;
pub mod transfer;
pub mod ui;
pub use rs_ui::watch;
pub mod worker;
