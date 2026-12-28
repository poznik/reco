//! Windows: кто держит микрофон и захват звука.

pub mod bubbles;
pub mod capture;
pub mod child;
pub mod pipe;
pub mod play;
pub mod process;
pub mod registry;
pub mod secrets;
pub mod sessions;
pub mod shell;
pub mod system;
pub mod titles;
pub mod tray;
pub mod widget;

pub use windows_core::{Error, Result};
