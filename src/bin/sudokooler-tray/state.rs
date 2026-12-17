//! Cross-platform tray status view model and formatting helpers.

use sudokooler::devices::TempUnit;
use sudokooler::runtime::RuntimeEvent;
use sudokooler::sensors::{SensorStatus, Telemetry};

/// Snapshot of live daemon/cooler status displayed in the tray tooltip and menu.
#[derive(Debug, Clone, Default)]
pub struct TrayState {
    /// Human-readable sensor backend identifier.
    pub backend: Option<&'static str>,
    /// Structured sensor availability status used for menu actions and sensor labels.
    pub sensor_status: Option<SensorStatus>,
    /// Connected cooler product name.
    pub device_name: Option<String>,
    /// Most recent telemetry sample received while connected.
    pub latest_telemetry: Option<Telemetry>,
    /// Active temperature display unit (`°C` or `°F`).
    pub temp_unit: TempUnit,
    /// Whether the cooler HID device is currently open and receiving frames.
    pub connected: bool,
    /// Whether display streaming is paused by the user.
    pub paused: bool,
    /// Most recent open, sensor, or USB write error message.
    pub last_error: Option<String>,
}

/// Applies a [`RuntimeEvent`] from the worker thread to `state`.
pub fn apply_event(state: &mut TrayState, event: RuntimeEvent) {
    match event {
        RuntimeEvent::Started {
            backend, status, ..
        } => {
            state.backend = Some(backend);
            state.sensor_status = Some(status);
        }
        RuntimeEvent::Connected { device_name, .. } => {
            state.device_name = Some(device_name);
            state.connected = true;
            state.last_error = None;
        }
        RuntimeEvent::WaitingForDevice => {
            state.connected = false;
            state.latest_telemetry = None;
            state.last_error = None;
        }
        RuntimeEvent::OpenError(err) => {
            state.connected = false;
            state.last_error = Some(err);
        }
        RuntimeEvent::Telemetry {
            device_name,
            telemetry,
            temp_unit,
        } => {
            state.device_name = Some(device_name);
            state.latest_telemetry = Some(telemetry);
            state.temp_unit = temp_unit;
            state.connected = true;
            state.last_error = None;
        }
        RuntimeEvent::Paused => {
            state.paused = true;
            state.connected = false;
            state.latest_telemetry = None;
        }
        RuntimeEvent::Resumed => {
            state.paused = false;
        }
        RuntimeEvent::SensorError(err) => {
            state.last_error = Some(err);
        }
        RuntimeEvent::WriteError(err) => {
            state.connected = false;
            state.latest_telemetry = None;
            state.last_error = Some(err);
        }
        RuntimeEvent::ShuttingDown => {
            state.connected = false;
        }
    }
}

/// Converts `temp_c` into `unit` and returns `(converted_value, unit_suffix)`.
fn display_temp(temp_c: f32, unit: TempUnit) -> (f32, &'static str) {
    let suffix = match unit {
        TempUnit::C => "°C",
        TempUnit::F => "°F",
    };
    (unit.from_celsius(temp_c), suffix)
}

/// Formats the tray hover tooltip (clamped to 127 chars for `NOTIFYICONDATAW.szTip`).
pub fn format_tooltip(state: &TrayState) -> String {
    let raw = if state.paused {
        "sudokooler — Display Paused".to_owned()
    } else if let Some(t) = state.latest_telemetry {
        let (temp, unit) = display_temp(t.cpu_temp_c, state.temp_unit);
        format!(
            "sudokooler — {temp:.1}{unit} | {}W | {}% | {} MHz",
            t.cpu_power_w, t.cpu_usage_pct, t.cpu_freq_mhz
        )
    } else if let Some(err) = &state.last_error {
        format!("sudokooler — {err}")
    } else {
        "sudokooler — Waiting for cooler...".to_owned()
    };

    // `NOTIFYICONDATAW.szTip` is `[u16; 128]`, leaving room for at most 127 chars + NUL.
    raw.chars().take(127).collect()
}

/// Formats the top disabled status line in the tray popup menu.
pub fn format_status_line(state: &TrayState) -> String {
    if state.paused {
        return "Status: Display Paused".to_owned();
    }
    if let Some(t) = state.latest_telemetry {
        let (temp, unit) = display_temp(t.cpu_temp_c, state.temp_unit);
        let name = state.device_name.as_deref().unwrap_or("Cooler");
        return format!(
            "{name}: {temp:.1}{unit} · {}W · {}% · {} MHz",
            t.cpu_power_w, t.cpu_usage_pct, t.cpu_freq_mhz
        );
    }
    if let Some(err) = &state.last_error {
        return format!("Error: {err}");
    }
    "Status: Waiting for cooler...".to_owned()
}

/// Formats a concise human-readable sensor backend line for the tray popup menu.
pub fn format_sensor_line(state: &TrayState) -> String {
    match (state.sensor_status, state.backend) {
        (Some(SensorStatus::PawnIoAmd), _) => "Sensors: PawnIO (AMD)".to_owned(),
        (Some(SensorStatus::PawnIoIntel), _) => "Sensors: PawnIO (Intel)".to_owned(),
        (Some(SensorStatus::ElevationRequired), _) => {
            "Sensors: PDH only (PawnIO needs Admin)".to_owned()
        }
        (Some(SensorStatus::ModuleMissing), _) => {
            "Sensors: PDH only (PawnIO module missing)".to_owned()
        }
        (Some(SensorStatus::DriverUnavailable), _) => {
            "Sensors: PDH only (PawnIO not installed)".to_owned()
        }
        (Some(SensorStatus::Active), Some(b)) => format!("Sensors: {b}"),
        (Some(SensorStatus::Active), None) | (None, _) => "Sensors: initializing...".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_telemetry() -> Telemetry {
        Telemetry {
            cpu_temp_c: 47.0,
            cpu_usage_pct: 16,
            cpu_power_w: 40,
            cpu_freq_mhz: 5025,
        }
    }

    #[test]
    fn formats_tooltip_in_celsius_and_fahrenheit_within_limit() {
        let mut state = TrayState::default();
        apply_event(
            &mut state,
            RuntimeEvent::Telemetry {
                device_name: "Sudokoo SK700V".to_owned(),
                telemetry: sample_telemetry(),
                temp_unit: TempUnit::C,
            },
        );
        let tip_c = format_tooltip(&state);
        assert!(tip_c.contains("47.0°C"));
        assert!(tip_c.contains("40W"));
        assert!(tip_c.chars().count() <= 127);

        state.temp_unit = TempUnit::F;
        let tip_f = format_tooltip(&state);
        assert!(tip_f.contains("116.6°F"));

        state.last_error = Some("x".repeat(200));
        state.latest_telemetry = None;
        assert_eq!(format_tooltip(&state).chars().count(), 127);
    }

    #[test]
    fn formats_paused_and_waiting_states() {
        let mut state = TrayState::default();
        assert_eq!(format_tooltip(&state), "sudokooler — Waiting for cooler...");
        assert_eq!(format_status_line(&state), "Status: Waiting for cooler...");

        apply_event(&mut state, RuntimeEvent::Paused);
        assert_eq!(format_tooltip(&state), "sudokooler — Display Paused");
        assert_eq!(format_status_line(&state), "Status: Display Paused");
    }

    #[test]
    fn formats_sensor_line_for_pawnio_and_pdh() {
        let mut state = TrayState::default();
        assert_eq!(format_sensor_line(&state), "Sensors: initializing...");

        apply_event(
            &mut state,
            RuntimeEvent::Started {
                backend: "windows (PawnIO AMDFamily17 + Win32 PDH)",
                status: SensorStatus::PawnIoAmd,
                status_note: None,
            },
        );
        assert_eq!(format_sensor_line(&state), "Sensors: PawnIO (AMD)");

        apply_event(
            &mut state,
            RuntimeEvent::Started {
                backend: "windows (PawnIO IntelMSR + Win32 PDH)",
                status: SensorStatus::PawnIoIntel,
                status_note: None,
            },
        );
        assert_eq!(format_sensor_line(&state), "Sensors: PawnIO (Intel)");

        apply_event(
            &mut state,
            RuntimeEvent::Started {
                backend: "windows (Win32 PDH only)",
                status: SensorStatus::ElevationRequired,
                status_note: Some("access denied opening PawnIO (run as Administrator)".to_owned()),
            },
        );
        assert_eq!(
            format_sensor_line(&state),
            "Sensors: PDH only (PawnIO needs Admin)"
        );

        apply_event(
            &mut state,
            RuntimeEvent::Started {
                backend: "windows (Win32 PDH only)",
                status: SensorStatus::ModuleMissing,
                status_note: Some(
                    "signed PawnIO module (AMDFamily17.bin) not found in standard paths".to_owned(),
                ),
            },
        );
        assert_eq!(
            format_sensor_line(&state),
            "Sensors: PDH only (PawnIO module missing)"
        );

        apply_event(
            &mut state,
            RuntimeEvent::Started {
                backend: "windows (Win32 PDH only)",
                status: SensorStatus::DriverUnavailable,
                status_note: Some("PawnIO driver unavailable".to_owned()),
            },
        );
        assert_eq!(
            format_sensor_line(&state),
            "Sensors: PDH only (PawnIO not installed)"
        );
    }
}
