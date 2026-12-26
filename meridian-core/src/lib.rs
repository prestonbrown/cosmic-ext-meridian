//! Meridian's calibration logic: targets, matching, monitor control and Argyll parsing.
//! Nothing here touches hardware; backends implement [`ddc::MonitorControl`] and
//! [`adjust::Meter`].

#![cfg_attr(not(test), warn(clippy::print_stderr, clippy::print_stdout))]

pub mod adjust;
pub mod argyll;
pub mod color;
pub mod ddc;
pub mod edid;
pub mod eye;
pub mod gamut;
pub mod goal;
pub mod matching;
pub mod sim;
