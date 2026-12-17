//! Core library for driving Sudokoo CPU cooler USB HID displays.
//!
//! Exposes device configuration and safety allowlisting ([`config`]), USB HID
//! transport and protocol encoders ([`hid`]), and platform CPU telemetry
//! providers ([`sensors`]).

pub mod config;
pub mod hid;
pub mod runtime;
pub mod sensors;
