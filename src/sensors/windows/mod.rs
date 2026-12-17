//! Standalone Windows CPU sensor backend using Win32 PDH and the signed **PawnIO** kernel driver.
//!
//! - **CPU usage & effective clock speed**: collected via Win32 Performance Data Helper (PDH)
//!   `\Processor Information(_Total)\% Processor Utility` (with legacy `% Processor Time` fallback)
//!   and `Processor Frequency * (% Processor Performance / 100)`.
//! - **CPU temperature & package wattage**: collected via `\\?\GLOBALROOT\Device\PawnIO` over
//!   Win32 `DeviceIoControl` when PawnIO is installed and the process is elevated.
//!
//! If PawnIO is unavailable or lacks administrator rights, `WindowsSensors` degrades gracefully
//! to PDH-only (reporting `0.0°C` / `0W` and surfacing the reason via `status_note()`).

mod pawnio;
mod pdh;

use anyhow::Result;

use super::{SensorProvider, SensorStatus, Telemetry};
use pawnio::PawnIoBackend;
use pdh::PdhCpuCounters;

/// Standalone Windows sensor provider combining Win32 PDH (usage & clock speed)
/// with PawnIO (`AMDFamily17.bin` / `IntelMSR.bin`) for CPU temperature & wattage.
pub struct WindowsSensors {
    pdh: PdhCpuCounters,
    pawnio: PawnIoBackend,
}

impl WindowsSensors {
    /// Initializes Win32 PDH counters and attempts to open PawnIO (`AMDFamily17.bin` or `IntelMSR.bin`).
    pub fn new() -> Result<Self> {
        let pdh = PdhCpuCounters::new()?;
        let pawnio = PawnIoBackend::new();
        Ok(Self { pdh, pawnio })
    }
}

impl SensorProvider for WindowsSensors {
    fn read(&mut self) -> Result<Telemetry> {
        let (cpu_usage_pct, cpu_freq_mhz) = self.pdh.sample()?;
        let (cpu_temp_c, cpu_power_w) = self.pawnio.sample();

        Ok(Telemetry {
            cpu_temp_c,
            cpu_usage_pct,
            cpu_power_w,
            cpu_freq_mhz,
        })
    }

    fn backend_name(&self) -> &'static str {
        self.pawnio.backend_name()
    }

    fn status(&self) -> SensorStatus {
        self.pawnio.status()
    }

    fn status_note(&self) -> Option<&str> {
        self.pawnio.status_note()
    }
}
