//! Built-in Sudokoo cooler device definitions, wire-protocol trait, and USB safety registry.
//!
//! Each supported Sudokoo cooler model lives in its own submodule under `src/devices/`
//! (for example, [`sk700v`]) and implements [`DeviceDriver`]. Built-in drivers are
//! registered in [`BUILTIN_DRIVERS`] and validated against our `VID == 0x381C` hardware
//! safety rules.

pub mod sk700v;

use std::collections::HashSet;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::sensors::Telemetry;

/// Sudokoo USB Vendor ID (`0x381C`). All devices opened by `sudokooler` must match this VID.
pub const SUDOKOO_VID: u16 = 0x381C;

/// Temperature display unit sent to the cooler's firmware.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum TempUnit {
    /// Degrees Celsius (`0x00` wire flag).
    #[default]
    C,
    /// Degrees Fahrenheit (`0x01` wire flag).
    F,
}

impl TempUnit {
    /// Converts a temperature in degrees Celsius into this display unit.
    pub fn from_celsius(self, temp_c: f32) -> f32 {
        match self {
            Self::C => temp_c,
            Self::F => temp_c * 9.0 / 5.0 + 32.0,
        }
    }
}

/// Static hardware & USB HID descriptor specification for a Sudokoo cooler model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceSpec {
    /// Human-readable product name (e.g., `"Sudokoo SK700V"`).
    pub name: &'static str,
    /// Wire protocol identifier (e.g., `"sk700v"`).
    pub protocol: &'static str,
    /// USB Vendor ID; validated to equal [`SUDOKOO_VID`] (`0x381C`).
    pub vid: u16,
    /// USB Product ID (e.g., `0x0003` for SK700V).
    pub pid: u16,
    /// Safety switch: only `enabled = true` devices may be opened or written over USB.
    pub enabled: bool,
    /// Indicates whether the device has been verified against physical hardware captures.
    pub verified: bool,
    /// Leading HID Report ID byte (typically `0x10`).
    pub report_id: u8,
    /// Fixed padded HID output report size in bytes (typically `64`).
    pub report_length: usize,
    /// Reference wattage corresponding to 100% on the cooler's power bar (if applicable).
    pub power_bar_max_w: u16,
    /// Default display temperature unit (`C` or `F`).
    pub default_temp_unit: TempUnit,
    /// Optional HID usage page filter for multi-collection USB devices.
    pub usage_page: Option<u16>,
    /// Optional USB interface number filter.
    pub interface_number: Option<i32>,
}

/// Hardware specification and USB HID wire-protocol encoder for a Sudokoo cooler.
pub trait DeviceDriver: Send + Sync {
    /// Static hardware specification for this cooler.
    fn spec(&self) -> &'static DeviceSpec;

    /// Control reports transmitted immediately after opening the device.
    fn init_reports(&self) -> Result<Vec<Vec<u8>>>;

    /// Control reports transmitted best-effort during clean shutdown.
    fn shutdown_reports(&self) -> Result<Vec<Vec<u8>>>;

    /// Encodes a [`Telemetry`] sample into one or more HID Output reports.
    fn encode_telemetry(&self, telemetry: &Telemetry, unit: TempUnit) -> Result<Vec<Vec<u8>>>;
}

/// Registry of all built-in Sudokoo cooler drivers.
///
/// Note: Other `0x381C` PIDs (`0x0001`, `0x0002`, `0x0004`, `0x0005` — SK700V MACH,
/// SK620V, PROTEUS, ENERGLO) remain omitted/disabled until captured and verified on
/// physical hardware.
static BUILTIN_DRIVERS: &[&'static dyn DeviceDriver] = &[&sk700v::Sk700vDriver];

/// Validated registry of Sudokoo [`DeviceDriver`] implementations.
#[derive(Clone)]
pub struct DeviceRegistry {
    drivers: Vec<&'static dyn DeviceDriver>,
}

impl DeviceRegistry {
    /// Loads and validates the built-in Sudokoo cooler registry.
    pub fn builtin() -> Result<Self> {
        Self::from_drivers(BUILTIN_DRIVERS.to_vec())
    }

    /// Validates and wraps an explicit list of device drivers.
    pub fn from_drivers(drivers: Vec<&'static dyn DeviceDriver>) -> Result<Self> {
        let registry = Self { drivers };
        registry.validate()?;
        Ok(registry)
    }

    /// Enforces hardware safety and wire-framing invariants across every registered driver.
    pub fn validate(&self) -> Result<()> {
        let mut enabled_pids = HashSet::new();

        for driver in &self.drivers {
            let spec = driver.spec();

            if spec.name.trim().is_empty() {
                bail!("invalid device '<unnamed>': name must not be empty");
            }
            if spec.vid != SUDOKOO_VID {
                bail!(
                    "invalid device '{}': VID 0x{:04X} does not match Sudokoo VID 0x{:04X}",
                    spec.name,
                    spec.vid,
                    SUDOKOO_VID
                );
            }
            if spec.power_bar_max_w == 0 {
                bail!(
                    "invalid device '{}': power_bar_max_w must be greater than 0",
                    spec.name
                );
            }
            if spec.report_length == 0 {
                bail!(
                    "invalid device '{}': report_length must be greater than 0",
                    spec.name
                );
            }

            // Validate init/shutdown control reports match the declared length and Report ID.
            let init = driver.init_reports()?;
            let shutdown = driver.shutdown_reports()?;
            for report in init.iter().chain(shutdown.iter()) {
                if report.len() != spec.report_length {
                    bail!(
                        "invalid device '{}': control report length {} != expected {}",
                        spec.name,
                        report.len(),
                        spec.report_length
                    );
                }
                if report[0] != spec.report_id {
                    bail!(
                        "invalid device '{}': control report starts with 0x{:02X}, expected report_id 0x{:02X}",
                        spec.name,
                        report[0],
                        spec.report_id
                    );
                }
            }

            if spec.enabled && !enabled_pids.insert(spec.pid) {
                bail!("duplicate enabled device driver for PID 0x{:04X}", spec.pid);
            }
        }

        Ok(())
    }

    /// Returns the enabled device driver matching `pid`, if any.
    pub fn find_enabled_by_pid(&self, pid: u16) -> Option<&'static dyn DeviceDriver> {
        self.drivers
            .iter()
            .copied()
            .find(|d| d.spec().enabled && d.spec().pid == pid)
    }

    /// Returns any registered driver (enabled or disabled) matching `pid` for diagnostics.
    pub fn find_by_pid(&self, pid: u16) -> Option<&'static dyn DeviceDriver> {
        self.drivers.iter().copied().find(|d| d.spec().pid == pid)
    }

    /// Returns the first enabled device driver (useful for `--dry-run` without attached hardware).
    pub fn first_enabled(&self) -> Option<&'static dyn DeviceDriver> {
        self.drivers.iter().copied().find(|d| d.spec().enabled)
    }
}

/// Zero-pads a slice up to `report_length`.
pub fn pad_report(bytes: &[u8], report_length: usize) -> Result<Vec<u8>> {
    if bytes.len() > report_length {
        bail!(
            "packet length {} exceeds report_length {}",
            bytes.len(),
            report_length
        );
    }
    let mut padded = vec![0u8; report_length];
    padded[..bytes.len()].copy_from_slice(bytes);
    Ok(padded)
}

/// Formats a byte slice as lowercase contiguous hex.
pub fn format_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Parses a hex string (ignoring whitespace) and zero-pads it to `report_length` for unit tests.
#[cfg(test)]
pub(crate) fn decode_hex_packet(hex: &str, report_length: usize) -> Result<Vec<u8>> {
    use anyhow::Context;

    let clean: String = hex.chars().filter(|c| !c.is_whitespace()).collect();
    if clean.is_empty() {
        bail!("hex packet must not be empty");
    }
    if !clean.len().is_multiple_of(2) {
        bail!("hex packet length ({}) must be even", clean.len());
    }

    let mut raw = Vec::with_capacity(clean.len() / 2);
    for chunk in clean.as_bytes().as_chunks::<2>().0 {
        let pair = std::str::from_utf8(chunk).with_context(|| {
            format!(
                "invalid UTF-8 in hex chunk '{}'",
                String::from_utf8_lossy(chunk)
            )
        })?;
        let byte =
            u8::from_str_radix(pair, 16).with_context(|| format!("invalid hex byte '{pair}'"))?;
        raw.push(byte);
    }

    pad_report(&raw, report_length)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_registry_is_valid() {
        let registry = DeviceRegistry::builtin().expect("builtin registry must be valid");
        let sk700v = registry
            .find_enabled_by_pid(0x0003)
            .expect("SK700V (0x0003) must be enabled in builtin registry");
        assert_eq!(sk700v.spec().vid, SUDOKOO_VID);
        assert!(sk700v.spec().verified);
        assert_eq!(sk700v.spec().report_length, 64);

        // Unverified 0x381C PIDs must not be enabled or present as guessed drivers.
        for unverified_pid in [0x0001u16, 0x0002, 0x0004, 0x0005] {
            assert!(
                registry.find_enabled_by_pid(unverified_pid).is_none(),
                "unverified PID 0x{unverified_pid:04X} must not be enabled"
            );
            assert!(
                registry.find_by_pid(unverified_pid).is_none(),
                "unverified PID 0x{unverified_pid:04X} should remain omitted until verified"
            );
        }
    }

    #[test]
    fn rejects_non_sudokoo_vid() {
        struct BadVendorDriver;

        static BAD_SPEC: DeviceSpec = DeviceSpec {
            name: "Wrong Vendor",
            protocol: "sk700v",
            vid: 0x3633,
            pid: 0x0003,
            enabled: true,
            verified: false,
            report_id: 0x10,
            report_length: 64,
            power_bar_max_w: 160,
            default_temp_unit: TempUnit::C,
            usage_page: None,
            interface_number: None,
        };

        impl DeviceDriver for BadVendorDriver {
            fn spec(&self) -> &'static DeviceSpec {
                &BAD_SPEC
            }
            fn init_reports(&self) -> Result<Vec<Vec<u8>>> {
                Ok(vec![])
            }
            fn shutdown_reports(&self) -> Result<Vec<Vec<u8>>> {
                Ok(vec![])
            }
            fn encode_telemetry(&self, _: &Telemetry, _: TempUnit) -> Result<Vec<Vec<u8>>> {
                Ok(vec![])
            }
        }

        let err = DeviceRegistry::from_drivers(vec![&BadVendorDriver])
            .err()
            .expect("non-Sudokoo VID must fail validation");
        assert!(err.to_string().contains("0x381C"));
    }
}
