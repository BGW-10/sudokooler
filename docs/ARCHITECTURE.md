# Architecture Guide

`sudokooler` is a synchronous, cross-platform Rust daemon that samples host CPU telemetry and streams USB HID display reports to Sudokoo CPU coolers.

## Data Flow

```text
+-----------------------+     Telemetry     +-----------------------+     Vec<Vec<u8>>     +----------------+
|  SensorProvider       | ----------------> |  DeviceDriver         | -----------------> |  CoolerDevice  |
|  (src/sensors/)       |                   |  (src/devices/)       |                    |  (src/hid.rs)  |
+-----------------------+                   +-----------------------+                    +----------------+
  Windows:                                    Registry: BUILTIN_DRIVERS                    hidapi write()
   - WindowsSensors (PawnIO + Win32 PDH)       - Sk700vDriver                               VID == 0x381C
                                               - <future models>                            enabled PID only
  Linux:
   - LinuxSensors (/sys + /proc)
```

## Module Map

| Path | Responsibility |
| --- | --- |
| `src/lib.rs` | Library crate root re-exporting `devices`, `hid`, `runtime`, and `sensors` |
| `src/main.rs` | `clap` CLI (`--list-devices`, `--dry-run`, `--json`, `--interval-ms`, `--count`), `Ctrl+C` shutdown |
| `src/bin/sudokooler-tray/` | Native Win32 system tray companion (`tray`, `state`, `icon`, `menu`, `settings`, `startup`, `winutil`) |
| `src/runtime.rs` | Shared reconnect-aware polling loop, `RuntimeControl` (stop, pause/resume, live unit override), and `RuntimeEvent` stream |
| `src/devices/mod.rs` | `DeviceRegistry`, `DeviceSpec`, `DeviceDriver` trait, `BUILTIN_DRIVERS`, and USB safety validator |
| `src/devices/sk700v.rs` | `Sk700vDriver` hardware spec, init/shutdown frames, checksum calculator, and byte-for-byte capture unit tests |
| `src/hid.rs` | `hidapi` interface enumeration (`list_sudokoo_devices`) and `CoolerDevice` lifecycle (`open_first`, `send_init`, `send_telemetry`, `send_shutdown`) |
| `src/sensors/mod.rs` | `Telemetry` data contract, `SensorProvider` trait, and `default_provider()` OS factory |
| `src/sensors/windows/` | Standalone Windows provider (`WindowsSensors`) using Win32 PDH + PawnIO (`AMDFamily17.bin` / `IntelMSR.bin`) |
| `src/sensors/linux.rs` | Zero-dependency Linux provider (`LinuxSensors`) reading `/sys/class/hwmon`, `powercap`, `/proc/stat`, and `cpufreq` |

## Core Design Principles

1. **Dual Trait + Registry Abstractions:**
   - **Sensors (`SensorProvider` + `default_provider()`):** Each platform backend owns OS handles and polling state (`PDH_HQUERY`, PawnIO `HANDLE`, `/proc/stat` tick counters). On Windows, `WindowsSensors::new()` opens Win32 PDH and PawnIO (`AMDFamily17.bin` / `IntelMSR.bin`), degrading to PDH-only if PawnIO is unavailable.
   - **Devices (`DeviceDriver` + `BUILTIN_DRIVERS`):** Each cooler model owns its `DeviceSpec`, init/shutdown packets, and `encode_telemetry()` implementation in one self-contained module. Returning `Vec<Vec<u8>>` allows single-frame segmented displays (`SK700V`) and future multi-packet LCD transfers to share one interface.
2. **Hardware Safety Allowlisting:**
   - `DeviceRegistry::validate()` rejects any driver whose `vid != 0x381C` or whose control frames fail validation.
   - `CoolerDevice::open_first()` only opens devices matching `VID == 0x381C` and an `enabled = true` driver.
3. **Synchronous & Reconnect-Safe:**
   - No `tokio` or async runtime—just a 1 Hz blocking loop with `sleep_interruptible` (100 ms granularity for fast `Ctrl+C` exit).
   - USB write failures drop `CoolerDevice` (closing the OS handle via RAII `Drop`) and retry every 2 seconds without panicking.

## Go-to-Rust Quick Reference

| Go Concept | Rust Equivalent in `sudokooler` |
| --- | --- |
| Interface + constructor | `trait SensorProvider` / `trait DeviceDriver` + `Box<dyn SensorProvider>` / `BUILTIN_DRIVERS` |
| `(T, error)` + `if err != nil` | `anyhow::Result<T>` + `?` propagation |
| `defer handle.Close()` | `impl Drop for OwnedHandle` / `PdhQuery` / `HidDevice` (RAII) |
| Read-only pointer / slice arg | Borrowed reference (`&DeviceSpec`, `&[u8]`) |
| `atomic.Bool` + signal channel | `Arc<AtomicBool>` shared with `ctrlc::set_handler` |
