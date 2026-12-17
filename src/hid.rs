//! Cross-platform `hidapi` transport with strict `VID`/`PID` allowlisting.
//!
//! Only devices matching `VID == 0x381C` and an `enabled = true` entry in
//! [`DeviceRegistry`] are opened or written to, preventing accidental writes to
//! unrelated USB HID peripherals or unverified Sudokoo hardware.

use anyhow::{Context, Result, anyhow};
use hidapi::{DeviceInfo, HidApi, HidDevice};

use crate::devices::{DeviceDriver, DeviceRegistry, DeviceSpec, SUDOKOO_VID, TempUnit};
use crate::sensors::Telemetry;

/// Metadata about a discovered Sudokoo (`0x381C`) HID interface for diagnostics and `--list-devices`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct DetectedDevice {
    /// USB Vendor ID (`0x381C`).
    pub vid: u16,
    /// USB Product ID.
    pub pid: u16,
    /// HID usage page (vendor-defined pages are `0x00FF` or `>= 0xFF00`).
    pub usage_page: u16,
    /// HID usage ID within the usage page.
    pub usage: u16,
    /// USB interface number (`-1` if not applicable on the platform).
    pub interface_number: i32,
    /// USB manufacturer string.
    pub manufacturer: String,
    /// USB product string.
    pub product: String,
    /// OS-specific HID device path.
    pub path: String,
    /// Matched built-in cooler name, if known.
    pub matched_profile: Option<String>,
    /// Whether this PID is enabled for active USB writes.
    pub enabled: bool,
}

/// Active connection to an allowlisted Sudokoo HID cooler.
///
/// Go note: Rust has no garbage collector or `defer`; when `CoolerDevice` is dropped
/// (e.g., on USB disconnect or shutdown), `hidapi::HidDevice` closes its OS handle via RAII.
pub struct CoolerDevice {
    device: HidDevice,
    driver: &'static dyn DeviceDriver,
    temp_unit: TempUnit,
}

impl CoolerDevice {
    /// Enumerates USB HID interfaces, filters strictly to `VID == 0x381C` and an
    /// `enabled = true` driver in `registry`, opens the interface, and sends `init_reports()`.
    pub fn open_first(registry: &DeviceRegistry) -> Result<Option<Self>> {
        let api = HidApi::new().context("failed to initialize hidapi")?;

        // Collect all matching enabled candidates, prioritizing vendor-defined usage pages
        // (0x00FF / >= 0xFF00) if a composite USB device exposes multiple HID collections.
        let mut candidates: Vec<(&DeviceInfo, &'static dyn DeviceDriver)> = api
            .device_list()
            .filter(|dev| dev.vendor_id() == SUDOKOO_VID)
            .filter_map(|dev| {
                let driver = registry.find_enabled_by_pid(dev.product_id())?;
                if !matches_interface_filters(dev, driver.spec()) {
                    return None;
                }
                Some((dev, driver))
            })
            .collect();

        candidates.sort_by_key(|(dev, _)| !is_vendor_usage_page(dev.usage_page()));

        let Some((info, driver)) = candidates.into_iter().next() else {
            return Ok(None);
        };

        let spec = driver.spec();

        // Re-assert safety invariant before opening any HID path.
        if info.vendor_id() != SUDOKOO_VID || !spec.enabled {
            return Err(anyhow!(
                "refusing to open non-allowlisted device {:04X}:{:04X}",
                info.vendor_id(),
                info.product_id()
            ));
        }

        let device = api
            .open_path(info.path())
            .with_context(|| format!("failed to open HID path for {}", spec.name))?;

        let cooler = Self {
            device,
            driver,
            temp_unit: spec.default_temp_unit,
        };
        cooler.send_init()?;
        Ok(Some(cooler))
    }

    /// Returns the static device specification for this connection.
    pub fn spec(&self) -> &'static DeviceSpec {
        self.driver.spec()
    }

    /// Returns the active display protocol identifier (e.g., `"sk700v"`).
    pub fn protocol_name(&self) -> &'static str {
        self.driver.spec().protocol
    }

    /// Returns the currently active display temperature unit (`°C` / `°F`).
    pub fn temp_unit(&self) -> TempUnit {
        self.temp_unit
    }

    /// Updates the display temperature unit (`°C` / `°F`) used for subsequent telemetry frames.
    pub fn set_temp_unit(&mut self, unit: TempUnit) {
        self.temp_unit = unit;
    }

    /// Sends every configured initialization control packet (e.g., display ON).
    pub fn send_init(&self) -> Result<()> {
        for report in self.driver.init_reports()? {
            self.write_report(&report)
                .context("failed to send init packet")?;
        }
        Ok(())
    }

    /// Encodes `telemetry` via the active [`DeviceDriver`] and writes all resulting HID reports.
    pub fn send_telemetry(&self, telemetry: &Telemetry) -> Result<()> {
        for report in self.driver.encode_telemetry(telemetry, self.temp_unit)? {
            self.write_report(&report)
                .context("failed to send telemetry report")?;
        }
        Ok(())
    }

    /// Best-effort display turn-off on clean shutdown (ignores write errors if already unplugged).
    pub fn send_shutdown(&self) {
        if let Ok(reports) = self.driver.shutdown_reports() {
            for report in reports {
                let _ = self.write_report(&report);
            }
        }
    }

    /// Writes a single padded HID Output report, failing if zero bytes were accepted.
    fn write_report(&self, report: &[u8]) -> Result<()> {
        let written = self
            .device
            .write(report)
            .context("hidapi write error (device disconnected or busy)")?;
        if written == 0 {
            return Err(anyhow!("hidapi wrote 0 bytes"));
        }
        Ok(())
    }
}

/// Lists every connected HID interface matching `VID == 0x381C` without opening or writing to them.
pub fn list_sudokoo_devices(registry: &DeviceRegistry) -> Result<Vec<DetectedDevice>> {
    let api = HidApi::new().context("failed to initialize hidapi")?;
    let mut devices = Vec::new();

    for info in api.device_list() {
        if info.vendor_id() != SUDOKOO_VID {
            continue;
        }

        let driver = registry.find_by_pid(info.product_id());
        devices.push(DetectedDevice {
            vid: info.vendor_id(),
            pid: info.product_id(),
            usage_page: info.usage_page(),
            usage: info.usage(),
            interface_number: info.interface_number(),
            manufacturer: info.manufacturer_string().unwrap_or("").to_string(),
            product: info.product_string().unwrap_or("").to_string(),
            path: info.path().to_string_lossy().into_owned(),
            matched_profile: driver.map(|d| d.spec().name.to_owned()),
            enabled: driver.is_some_and(|d| d.spec().enabled),
        });
    }

    Ok(devices)
}

/// Returns `true` for vendor-defined HID usage pages (`0x00FF` or `0xFF00..=0xFFFF`).
fn is_vendor_usage_page(usage_page: u16) -> bool {
    usage_page == 0x00FF || usage_page >= 0xFF00
}

/// Checks optional `usage_page` and `interface_number` filters configured on `spec`.
fn matches_interface_filters(info: &DeviceInfo, spec: &DeviceSpec) -> bool {
    if let Some(expected_page) = spec.usage_page
        && info.usage_page() != expected_page
    {
        return false;
    }
    if let Some(expected_iface) = spec.interface_number
        && info.interface_number() != expected_iface
    {
        return false;
    }
    true
}
