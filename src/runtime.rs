//! Shared, reconnect-aware display polling loop and live control handles.
//!
//! Used by both the headless CLI daemon (`sudokooler`) and desktop frontends
//! (such as `sudokooler-tray`) so USB safety, reconnect backoff, pause/resume,
//! and live `°C`/`°F` switching share one tested implementation.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::Duration;

use anyhow::Result;

use crate::config::{DeviceRegistry, TempUnit};
use crate::hid::CoolerDevice;
use crate::sensors::{SensorProvider, Telemetry, default_provider};

const UNIT_PROFILE_DEFAULT: u8 = 0;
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
    /// Creates a new active (unpaused, profile-default unit) control handle.
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(true)),
            paused: Arc::new(AtomicBool::new(false)),
            temp_unit_override: Arc::new(AtomicU8::new(UNIT_PROFILE_DEFAULT)),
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

    /// Returns the live temperature unit override, or `None` to use the profile default.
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
            None => UNIT_PROFILE_DEFAULT,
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

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(1),
            max_count: 0,
            reconnect_backoff: Duration::from_secs(2),
        }
    }
}

/// Lifecycle and telemetry events emitted by [`run_loop`] and [`run_loop_with`].
#[derive(Debug, Clone, PartialEq)]
pub enum RuntimeEvent {
    Started {
        backend: &'static str,
        status_note: Option<String>,
    },
    Connected {
        device_name: String,
        vid: u16,
        pid: u16,
        protocol: &'static str,
    },
    WaitingForDevice,
    OpenError(String),
    Telemetry {
        device_name: String,
        telemetry: Telemetry,
        temp_unit: TempUnit,
    },
    Paused,
    Resumed,
    SensorError(String),
    WriteError(String),
    ShuttingDown,
}

/// Abstraction over a connected cooler display so [`run_loop_with`] can be unit-tested
/// without physical USB HID hardware.
pub trait DisplayTransport {
    fn device_name(&self) -> &str;
    fn vid(&self) -> u16;
    fn pid(&self) -> u16;
    fn protocol_name(&self) -> &'static str;
    fn temp_unit(&self) -> TempUnit;
    fn set_temp_unit(&mut self, unit: TempUnit);
    fn send_telemetry(&self, telemetry: &Telemetry) -> Result<()>;
    fn send_shutdown(&self);
}

impl DisplayTransport for CoolerDevice {
    fn device_name(&self) -> &str {
        &self.profile().name
    }

    fn vid(&self) -> u16 {
        self.profile().vid
    }

    fn pid(&self) -> u16 {
        self.profile().pid
    }

    fn protocol_name(&self) -> &'static str {
        CoolerDevice::protocol_name(self)
    }

    fn temp_unit(&self) -> TempUnit {
        self.profile().temp_unit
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
        status_note: sensors.status_note().map(str::to_owned),
    });

    let mut active_device: Option<(D, TempUnit)> = None;
    let mut waiting_logged = false;
    let mut was_paused = false;
    let mut iterations = 0usize;

    while control.is_running() {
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

        let telemetry = match sensors.read() {
            Ok(t) => t,
            Err(err) => {
                on_event(RuntimeEvent::SensorError(format!("{err:#}")));
                sleep_interruptible(config.interval, control);
                continue;
            }
        };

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

    struct MockSensors {
        reading: Telemetry,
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
        writes: usize,
        state: Rc<RefCell<MockDeviceState>>,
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
            let _ = self.writes;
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
        let mut sensors = MockSensors {
            reading: Telemetry {
                cpu_temp_c: 47.0,
                cpu_usage_pct: 16,
                cpu_power_w: 40,
                cpu_freq_mhz: 5025,
            },
        };
        let state = Rc::new(RefCell::new(MockDeviceState::default()));
        let control = RuntimeControl::new();
        let mut events = Vec::new();

        run_loop_with(
            &mut sensors,
            || {
                state.borrow_mut().opens += 1;
                Ok(Some(MockDevice {
                    unit: TempUnit::C,
                    fail_after: None,
                    writes: 0,
                    state: Rc::clone(&state),
                }))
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
        let mut sensors = MockSensors {
            reading: Telemetry {
                cpu_temp_c: 50.0,
                cpu_usage_pct: 20,
                cpu_power_w: 55,
                cpu_freq_mhz: 4800,
            },
        };
        let state = Rc::new(RefCell::new(MockDeviceState::default()));
        let control = RuntimeControl::new();
        let mut tick = 0usize;

        run_loop_with(
            &mut sensors,
            || {
                Ok(Some(MockDevice {
                    unit: TempUnit::C,
                    fail_after: None,
                    writes: 0,
                    state: Rc::clone(&state),
                }))
            },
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
        let mut sensors = MockSensors {
            reading: Telemetry {
                cpu_temp_c: 45.0,
                cpu_usage_pct: 10,
                cpu_power_w: 30,
                cpu_freq_mhz: 4000,
            },
        };
        let state = Rc::new(RefCell::new(MockDeviceState::default()));
        let control = RuntimeControl::new();
        let mut events = Vec::new();
        let mut resumed_once = false;

        run_loop_with(
            &mut sensors,
            || {
                state.borrow_mut().opens += 1;
                Ok(Some(MockDevice {
                    unit: TempUnit::C,
                    fail_after: None,
                    writes: 0,
                    state: Rc::clone(&state),
                }))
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
        let mut sensors = MockSensors {
            reading: Telemetry {
                cpu_temp_c: 48.0,
                cpu_usage_pct: 25,
                cpu_power_w: 60,
                cpu_freq_mhz: 4900,
            },
        };
        let state = Rc::new(RefCell::new(MockDeviceState::default()));
        let control = RuntimeControl::new();
        let mut events = Vec::new();
        let mut attempt = 0usize;

        run_loop_with(
            &mut sensors,
            || {
                attempt += 1;
                state.borrow_mut().opens += 1;
                Ok(Some(MockDevice {
                    unit: TempUnit::C,
                    fail_after: if attempt == 1 { Some(0) } else { None },
                    writes: 0,
                    state: Rc::clone(&state),
                }))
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
