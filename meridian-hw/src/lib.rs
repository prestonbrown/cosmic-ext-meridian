//! Hardware behind [`meridian_core`]'s traits: monitors over DDC/CI and colorimeters
//! through Argyll's `spotread`.

#![cfg_attr(not(test), warn(clippy::print_stderr, clippy::print_stdout))]

#[macro_use]
mod say;
pub mod argyll;
pub mod eye;
pub mod fake;
pub mod hardware;
pub mod monitor;
pub mod patch;
pub mod progress;
pub mod recovery;
pub mod session;
pub mod setup;
pub mod spotread;
pub mod store;
pub mod tint;
pub mod window;

/// What the app's windows are called to the desktop.
pub const APP_ID: &str = "io.github.prestonbrown.Meridian";
