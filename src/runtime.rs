//! Shared, reconnect-aware display polling loop and live control handles.
//!
//! Used by both the headless CLI daemon (`sudokooler`) and desktop frontends
//! (such as `sudokooler-tray`) so USB safety, reconnect backoff, pause/resume,
//! and live `°C`/`°F` switching share one tested implementation.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::Duration;

use anyhow::Result;

use crate::devices::{DeviceRegistry, TempUnit};
use crate::hid::CoolerDevice;
use crate::sensors::{SensorProvider, SensorStatus, Telemetry, default_provider};

const UNIT_DEVICE_DEFAULT: u8 = 0;
const UNIT_CELSIUS: u8 = 1;
const UNIT_FAHRENHEIT: u8 = 2;

/// Thread-safe control handle for stopping, pausing, or overriding the unit
/// of a running [`run_loop`] session.
#[derive(Debug, Clone)]
pub struct RuntimeControl {
    running: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    temp_unit_override: Arc<AtomicU8>,
}

impl Default for RuntimeControl {
    fn default() -> Self {
        Self::new()
    }
}

impl RuntimeControl {
    /// Creates a new active (unpaused, device-default unit) control handle.
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(true)),
            paused: Arc::new(AtomicBool::new(false)),
            temp_unit_override: Arc::new(AtomicU8::new(UNIT_DEVICE_DEFAULT)),
        }
    }

    /// Returns `true` until [`Self::stop`] is called.
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// Signals the polling loop and interruptible sleeps to exit cleanly.
    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
    }

    /// Returns `true` when display streaming is paused.
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    /// Pauses (`true`) or resumes (`false`) display streaming.
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::SeqCst);
    }

    /// Returns the live temperature unit override, or `None` to use the device default.
    pub fn temp_unit_override(&self) -> Option<TempUnit> {
        match self.temp_unit_override.load(Ordering::SeqCst) {
            UNIT_CELSIUS => Some(TempUnit::C),
            UNIT_FAHRENHEIT => Some(TempUnit::F),
            _ => None,
        }
    }

    /// Sets or clears the live temperature unit override.
    pub fn set_temp_unit_override(&self, unit: Option<TempUnit>) {
        let encoded = match unit {
            None => UNIT_DEVICE_DEFAULT,
            Some(TempUnit::C) => UNIT_CELSIUS,
            Some(TempUnit::F) => UNIT_FAHRENHEIT,
        };
        self.temp_unit_override.store(encoded, Ordering::SeqCst);
    }
}

/// Timing and iteration settings for [`run_loop`].
#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    /// Delay between consecutive sensor polls.
    pub interval: Duration,
    /// Maximum number of successful telemetry frames to send (`0` = unlimited).
    pub max_count: usize,
    /// Backoff delay when waiting for a cooler or recovering from a USB error.
    pub reconnect_backoff: Duration,
}

impl RuntimeConfig {
    /// Default polling interval used by both command-line entry points.
    pub const DEFAULT_INTERVAL_MS: u64 = 1_000;

    /// Normalize a user-supplied interval without constraining custom runtimes or tests.
    pub fn polling_interval(interval_ms: u64) -> Duration {
        Duration::from_millis(interval_ms.max(100))
    }
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            interval: Duration::from_millis(Self::DEFAULT_INTERVAL_MS),
            max_count: 0,
            reconnect_backoff: Duration::from_secs(2),
        }
    }
}

/// Lifecycle and telemetry events emitted by [`run_loop`] and [`run_loop_with`].
#[derive(Debug, Clone, PartialEq)]
pub enum RuntimeEvent {
    /// Emitted once after the platform sensor provider initializes.
    Started {
        backend: &'static str,
        status: SensorStatus,
        status_note: Option<String>,
    },
    /// Emitted when an allowlisted cooler HID device is opened and initialized.
    Connected {
        device_name: String,
        vid: u16,
        pid: u16,
        protocol: &'static str,
    },
    /// Emitted once per disconnect/startup wait when no matching cooler is attached.
    WaitingForDevice,
    /// Opening or initializing a matched cooler failed (will retry after backoff).
    OpenError(String),
    /// Emitted after each telemetry packet is written to the cooler.
    Telemetry {
        device_name: String,
        telemetry: Telemetry,
        temp_unit: TempUnit,
    },
    /// Display streaming was paused (display-off sent and USB handle released).
    Paused,
    /// Display streaming resumed from paused state.
    Resumed,
    /// Sensor read failed for one tick (loop continues).
    SensorError(String),
    /// USB write failed (stale device handle dropped; reconnect will follow).
    WriteError(String),
    /// Emitted just before sending the final display-off packet on exit.
    ShuttingDown,
}

/// Abstraction over a connected cooler display so [`run_loop_with`] can be unit-tested
/// without physical USB HID hardware.
pub trait DisplayTransport {
    /// Human-readable cooler model name.
    fn device_name(&self) -> &str;
    /// USB Vendor ID.
    fn vid(&self) -> u16;
    /// USB Product ID.
    fn pid(&self) -> u16;
    /// Wire protocol identifier (e.g., `"sk700v"`).
    fn protocol_name(&self) -> &'static str;
    /// Currently active display temperature unit (`°C` or `°F`).
    fn temp_unit(&self) -> TempUnit;
    /// Overrides the display temperature unit for subsequent frames.
    fn set_temp_unit(&mut self, unit: TempUnit);
    /// Encodes and transmits a telemetry sample.
    fn send_telemetry(&self, telemetry: &Telemetry) -> Result<()>;
    /// Best-effort display turn-off before closing the transport.
    fn send_shutdown(&self);
}

impl DisplayTransport for CoolerDevice {
    fn device_name(&self) -> &str {
        self.spec().name
    }

    fn vid(&self) -> u16 {
        self.spec().vid
    }

    fn pid(&self) -> u16 {
        self.spec().pid
    }

    fn protocol_name(&self) -> &'static str {
        CoolerDevice::protocol_name(self)
    }

    fn temp_unit(&self) -> TempUnit {
        CoolerDevice::temp_unit(self)
    }

    fn set_temp_unit(&mut self, unit: TempUnit) {
        CoolerDevice::set_temp_unit(self, unit);
    }

    fn send_telemetry(&self, telemetry: &Telemetry) -> Result<()> {
        CoolerDevice::send_telemetry(self, telemetry)
    }

    fn send_shutdown(&self) {
        CoolerDevice::send_shutdown(self);
    }
}

/// Runs the platform sensor provider and streams telemetry to the first matching
/// allowlisted Sudokoo device until `control.stop()` is called or `config.max_count` is reached.
pub fn run_loop<F>(
    registry: &DeviceRegistry,
    config: &RuntimeConfig,
    control: &RuntimeControl,
    on_event: F,
) -> Result<()>
where
    F: FnMut(RuntimeEvent),
{
    let mut sensors = default_provider()?;
    run_loop_with(
        sensors.as_mut(),
        || CoolerDevice::open_first(registry),
        config,
        control,
        on_event,
    )
}

/// Dependency-injected variant of [`run_loop`] used for testing and custom transports.
pub fn run_loop_with<D, OpenFn, EventFn>(
    sensors: &mut dyn SensorProvider,
    mut open_device: OpenFn,
    config: &RuntimeConfig,
    control: &RuntimeControl,
    mut on_event: EventFn,
) -> Result<()>
where
    D: DisplayTransport,
    OpenFn: FnMut() -> Result<Option<D>>,
    EventFn: FnMut(RuntimeEvent),
{
    on_event(RuntimeEvent::Started {
        backend: sensors.backend_name(),
        status: sensors.status(),
        status_note: sensors.status_note().map(str::to_owned),
    });

    // Pair each open device with its built-in default unit so clearing a live
    // `temp_unit_override` restores the device's original unit.
    let mut active_device: Option<(D, TempUnit)> = None;
    let mut waiting_logged = false;
    let mut was_paused = false;
    let mut iterations = 0usize;

    while control.is_running() {
        // 1. Handle pause/resume transitions (turns display off and releases USB handle).
        if control.is_paused() {
            if !was_paused {
                if let Some((dev, _)) = active_device.take() {
                    dev.send_shutdown();
                }
                on_event(RuntimeEvent::Paused);
                was_paused = true;
                waiting_logged = false;
            }
            sleep_interruptible(config.interval, control);
            continue;
        }

        if was_paused {
            on_event(RuntimeEvent::Resumed);
            was_paused = false;
        }

        // 2. Connect (or reconnect) to the first matching allowlisted cooler.
        if active_device.is_none() {
            match open_device() {
                Ok(Some(dev)) => {
                    let default_unit = dev.temp_unit();
                    on_event(RuntimeEvent::Connected {
                        device_name: dev.device_name().to_owned(),
                        vid: dev.vid(),
                        pid: dev.pid(),
                        protocol: dev.protocol_name(),
                    });
                    active_device = Some((dev, default_unit));
                    waiting_logged = false;
                }
                Ok(None) => {
                    if !waiting_logged {
                        on_event(RuntimeEvent::WaitingForDevice);
                        waiting_logged = true;
                    }
                    sleep_interruptible(config.reconnect_backoff, control);
                    continue;
                }
                Err(err) => {
                    on_event(RuntimeEvent::OpenError(format!("{err:#}")));
                    sleep_interruptible(config.reconnect_backoff, control);
                    continue;
                }
            }
        }

        // 3. Poll CPU telemetry from the active platform provider.
        let telemetry = match sensors.read() {
            Ok(t) => t,
            Err(err) => {
                on_event(RuntimeEvent::SensorError(format!("{err:#}")));
                sleep_interruptible(config.interval, control);
                continue;
            }
        };

        // 4. Apply any live °C/°F override and transmit the report(s) over USB HID.
        if let Some((dev, default_unit)) = active_device.as_mut() {
            let effective_unit = control.temp_unit_override().unwrap_or(*default_unit);
            if dev.temp_unit() != effective_unit {
                dev.set_temp_unit(effective_unit);
            }

            if let Err(err) = dev.send_telemetry(&telemetry) {
                on_event(RuntimeEvent::WriteError(format!("{err:#}")));
                active_device = None;
                sleep_interruptible(config.reconnect_backoff, control);
                continue;
            }

            on_event(RuntimeEvent::Telemetry {
                device_name: dev.device_name().to_owned(),
                telemetry,
                temp_unit: effective_unit,
            });
        }

        // 5. Enforce `--count` if configured and wait for the next polling tick.
        iterations += 1;
        if config.max_count > 0 && iterations >= config.max_count {
            break;
        }
        sleep_interruptible(config.interval, control);
    }

    if let Some((dev, _)) = active_device.take() {
        on_event(RuntimeEvent::ShuttingDown);
        dev.send_shutdown();
    }

    Ok(())
}

/// Sleeps in up to 100 ms chunks so `control.stop()` exits promptly.
pub fn sleep_interruptible(duration: Duration, control: &RuntimeControl) {
    let step = Duration::from_millis(100);
    let mut remaining = duration;
    while remaining > Duration::ZERO && control.is_running() {
        let chunk = remaining.min(step);
        std::thread::sleep(chunk);
        remaining = remaining.saturating_sub(chunk);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use anyhow::anyhow;

    use super::*;

    #[test]
    fn polling_interval_preserves_defaults_and_clamps_short_delays() {
        assert_eq!(RuntimeConfig::default().interval, Duration::from_secs(1));
        for (ms, expected) in [(0, 100), (99, 100), (100, 100), (101, 101), (1500, 1500)] {
            assert_eq!(
                RuntimeConfig::polling_interval(ms),
                Duration::from_millis(expected)
            );
        }
    }

    struct MockSensors {
        reading: Telemetry,
    }

    impl MockSensors {
        fn new(cpu_temp_c: f32, cpu_usage_pct: u8, cpu_power_w: u16, cpu_freq_mhz: u16) -> Self {
            Self {
                reading: Telemetry {
                    cpu_temp_c,
                    cpu_usage_pct,
                    cpu_power_w,
                    cpu_freq_mhz,
                },
            }
        }
    }

    impl SensorProvider for MockSensors {
        fn read(&mut self) -> Result<Telemetry> {
            Ok(self.reading)
        }

        fn backend_name(&self) -> &'static str {
            "mock-sensors"
        }
    }

    #[derive(Default)]
    struct MockDeviceState {
        sent_units: Vec<TempUnit>,
        shutdowns: usize,
        opens: usize,
    }

    struct MockDevice {
        unit: TempUnit,
        fail_after: Option<usize>,
        state: Rc<RefCell<MockDeviceState>>,
    }

    impl MockDevice {
        fn new(state: &Rc<RefCell<MockDeviceState>>, fail_after: Option<usize>) -> Self {
            Self {
                unit: TempUnit::C,
                fail_after,
                state: Rc::clone(state),
            }
        }
    }

    impl DisplayTransport for MockDevice {
        fn device_name(&self) -> &str {
            "Sudokoo SK700V"
        }

        fn vid(&self) -> u16 {
            0x381C
        }

        fn pid(&self) -> u16 {
            0x0003
        }

        fn protocol_name(&self) -> &'static str {
            "sk700v"
        }

        fn temp_unit(&self) -> TempUnit {
            self.unit
        }

        fn set_temp_unit(&mut self, unit: TempUnit) {
            self.unit = unit;
        }

        fn send_telemetry(&self, _telemetry: &Telemetry) -> Result<()> {
            let mut state = self.state.borrow_mut();
            if let Some(limit) = self.fail_after
                && state.sent_units.len() >= limit
            {
                return Err(anyhow!("simulated USB write error"));
            }
            state.sent_units.push(self.unit);
            Ok(())
        }

        fn send_shutdown(&self) {
            self.state.borrow_mut().shutdowns += 1;
        }
    }

    fn fast_config(max_count: usize) -> RuntimeConfig {
        RuntimeConfig {
            interval: Duration::ZERO,
            max_count,
            reconnect_backoff: Duration::ZERO,
        }
    }

    #[test]
    fn streams_telemetry_and_shuts_down_cleanly() {
        let mut sensors = MockSensors::new(47.0, 16, 40, 5025);
        let state = Rc::new(RefCell::new(MockDeviceState::default()));
        let control = RuntimeControl::new();
        let mut events = Vec::new();

        run_loop_with(
            &mut sensors,
            || {
                state.borrow_mut().opens += 1;
                Ok(Some(MockDevice::new(&state, None)))
            },
            &fast_config(2),
            &control,
            |ev| events.push(ev),
        )
        .unwrap();

        assert_eq!(state.borrow().opens, 1);
        assert_eq!(state.borrow().sent_units, vec![TempUnit::C, TempUnit::C]);
        assert_eq!(state.borrow().shutdowns, 1);
        assert!(matches!(events.first(), Some(RuntimeEvent::Started { .. })));
        assert!(matches!(events.last(), Some(RuntimeEvent::ShuttingDown)));
    }

    #[test]
    fn applies_and_clears_live_temp_unit_override() {
        let mut sensors = MockSensors::new(50.0, 20, 55, 4800);
        let state = Rc::new(RefCell::new(MockDeviceState::default()));
        let control = RuntimeControl::new();
        let mut tick = 0usize;

        run_loop_with(
            &mut sensors,
            || Ok(Some(MockDevice::new(&state, None))),
            &fast_config(3),
            &control,
            |ev| {
                if let RuntimeEvent::Telemetry { .. } = ev {
                    tick += 1;
                    if tick == 1 {
                        control.set_temp_unit_override(Some(TempUnit::F));
                    } else if tick == 2 {
                        control.set_temp_unit_override(None);
                    }
                }
            },
        )
        .unwrap();

        assert_eq!(
            state.borrow().sent_units,
            vec![TempUnit::C, TempUnit::F, TempUnit::C]
        );
    }

    #[test]
    fn pause_shuts_down_display_and_resume_reconnects() {
        let mut sensors = MockSensors::new(45.0, 10, 30, 4000);
        let state = Rc::new(RefCell::new(MockDeviceState::default()));
        let control = RuntimeControl::new();
        let mut events = Vec::new();
        let mut resumed_once = false;

        run_loop_with(
            &mut sensors,
            || {
                state.borrow_mut().opens += 1;
                Ok(Some(MockDevice::new(&state, None)))
            },
            &fast_config(2),
            &control,
            |ev| {
                if matches!(ev, RuntimeEvent::Telemetry { .. }) && !resumed_once {
                    control.set_paused(true);
                } else if matches!(ev, RuntimeEvent::Paused) && !resumed_once {
                    resumed_once = true;
                    control.set_paused(false);
                }
                events.push(ev);
            },
        )
        .unwrap();

        assert_eq!(state.borrow().opens, 2);
        assert_eq!(state.borrow().shutdowns, 2);
        assert!(events.contains(&RuntimeEvent::Paused));
        assert!(events.contains(&RuntimeEvent::Resumed));
    }

    #[test]
    fn write_error_drops_device_and_reconnects() {
        let mut sensors = MockSensors::new(48.0, 25, 60, 4900);
        let state = Rc::new(RefCell::new(MockDeviceState::default()));
        let control = RuntimeControl::new();
        let mut events = Vec::new();
        let mut attempt = 0usize;

        run_loop_with(
            &mut sensors,
            || {
                attempt += 1;
                state.borrow_mut().opens += 1;
                let fail_after = if attempt == 1 { Some(0) } else { None };
                Ok(Some(MockDevice::new(&state, fail_after)))
            },
            &fast_config(1),
            &control,
            |ev| events.push(ev),
        )
        .unwrap();

        assert_eq!(state.borrow().opens, 2);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, RuntimeEvent::WriteError(_)))
        );
        assert_eq!(state.borrow().sent_units, vec![TempUnit::C]);
    }
}
