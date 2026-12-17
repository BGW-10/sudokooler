//! Core library for driving Sudokoo CPU cooler USB HID displays.
//!
//! Exposes built-in cooler drivers and safety allowlisting ([`devices`]),
//! USB HID transport ([`hid`]), shared polling runtime ([`runtime`]), and
//! platform CPU telemetry providers ([`sensors`]).

pub mod devices;
pub mod hid;
pub mod runtime;
pub mod sensors;

#[cfg(windows)]
mod winutil;
