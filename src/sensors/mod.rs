//! Cross-platform CPU telemetry abstraction and platform backend factory.
//!
//! - **Windows**: uses `windows::WindowsSensors` (standalone PawnIO driver + Win32 PDH).
//! - **Linux**: uses `linux::LinuxSensors` (`/sys/class/hwmon`, `powercap`,
//!   `/proc/stat`, and `cpufreq`).

use anyhow::Result;
use serde::Serialize;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

/// Cross-platform CPU telemetry snapshot passed to protocol encoders.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Telemetry {
    /// CPU package or die (`Tctl/Tdie`) temperature in degrees Celsius.
    pub cpu_temp_c: f32,
    /// Total CPU utilization percentage (`0..=100`).
    pub cpu_usage_pct: u8,
    /// CPU package power draw in watts (`0..=999`).
    pub cpu_power_w: u16,
    /// Effective or average CPU clock speed in MHz.
    pub cpu_freq_mhz: u16,
}

/// Structured status of the active [`SensorProvider`] for UI and diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SensorStatus {
    /// Generic active backend (for example, Linux sysfs/procfs).
    #[default]
    Active,
    /// Windows PawnIO active with `AMDFamily17.bin`.
    PawnIoAmd,
    /// Windows PawnIO active with `IntelMSR.bin`.
    PawnIoIntel,
    /// PawnIO driver is present, but opening it returned `ERROR_ACCESS_DENIED`.
    ElevationRequired,
    /// PawnIO driver is openable, but the signed `.bin` module was not found.
    ModuleMissing,
    /// PawnIO driver is not installed or could not be initialized.
    DriverUnavailable,
}

/// Hardware telemetry backend interface.
///
/// Go note: Rust traits work like Go interfaces, except types explicitly declare
/// `impl SensorProvider for MyType` rather than satisfying interfaces structurally.
pub trait SensorProvider {
    /// Polls current CPU temperature, usage, power, and clock speed.
    fn read(&mut self) -> Result<Telemetry>;

    /// Human-readable identifier for the active sensor backend.
    fn backend_name(&self) -> &'static str;

    /// Structured sensor backend status (for tray status and actions).
    fn status(&self) -> SensorStatus {
        SensorStatus::Active
    }

    /// Optional diagnostic note when PawnIO is inactive (for tray status / diagnostics).
    fn status_note(&self) -> Option<&str> {
        None
    }
}

/// Factory returning the platform-native sensor provider (`Box<dyn SensorProvider>` is a trait
/// object, analogous to returning a Go interface value backed by a concrete struct).
pub fn default_provider() -> Result<Box<dyn SensorProvider>> {
    #[cfg(windows)]
    {
        Ok(Box::new(windows::WindowsSensors::new()?))
    }

    #[cfg(target_os = "linux")]
    {
        Ok(Box::new(linux::LinuxSensors::new()?))
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    {
        anyhow::bail!("no sensor backend implemented for this operating system")
    }
}
