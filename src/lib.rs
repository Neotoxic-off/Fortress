//! The app behind its window: the local server the page talks to, and what it needs of the system.
//! `main.rs` runs it in a window of Windows, `android/` in an Android app.

pub mod explorer;
pub mod grants;
pub mod handoff;
pub mod nearby;
pub mod onedrive;
#[cfg(windows)]
pub mod protection;
mod range;
pub mod recent;
pub mod secrets;
pub mod server;
pub mod update;
#[cfg(windows)]
pub mod window;
