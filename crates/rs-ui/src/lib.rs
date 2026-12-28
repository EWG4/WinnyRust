//! The look of rs-shell: views on plain Win32 windows, drawn by the CPU, with DWM's own glass,
//! shadow and round corners behind them.
//!
//! No swapchain, no graphics driver in the process, no VRAM. A frame is drawn only in response
//! to `WM_PAINT`, so an idle window uses no CPU.
//!
//! - [`window`]: RAII windows and the message loop
//! - [`view`]: a window with something drawn in it that reacts to the mouse
//! - [`text`]: DirectWrite, which shapes Arabic and finds fallback fonts
//! - [`menu`], [`field`]: context menus and text input in the same style

#[cfg(feature = "kit")]
pub mod backdrop;
#[cfg(feature = "kit")]
pub mod canvas;
#[cfg(feature = "kit")]
pub mod clipboard;
#[cfg(feature = "kit")]
pub mod dragover;
#[cfg(feature = "kit")]
pub mod editor;
#[cfg(feature = "kit")]
pub mod emoji;
#[cfg(feature = "kit")]
pub mod field;
#[cfg(feature = "kit")]
pub mod flow;
#[cfg(feature = "kit")]
pub mod frame;
#[cfg(feature = "kit")]
pub mod gdi;
#[cfg(feature = "kit")]
pub mod geometry;
#[cfg(feature = "kit")]
pub mod ghost;
#[cfg(feature = "kit")]
pub mod glass;
#[cfg(feature = "kit")]
pub mod host;
pub mod image;
#[cfg(feature = "kit")]
pub mod kept;
#[cfg(feature = "kit")]
pub mod liquid;
#[cfg(feature = "kit")]
pub mod menu;
#[cfg(feature = "kit")]
pub mod monitor;
#[cfg(feature = "kit")]
pub mod motion;
#[cfg(feature = "kit")]
mod packed;
#[cfg(feature = "kit")]
pub mod painter;
#[cfg(feature = "kit")]
pub mod programs;
#[cfg(feature = "kit")]
mod reader;
#[cfg(feature = "kit")]
mod recorder;
pub mod redirect;
pub mod shell;
#[cfg(feature = "kit")]
pub mod surface;
#[cfg(feature = "kit")]
pub mod text;
#[cfg(feature = "kit")]
pub mod theme;
#[cfg(feature = "kit")]
pub mod view;
#[cfg(feature = "kit")]
pub mod watch;
pub mod window;
