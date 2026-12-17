# Adding a New Cooler Device or Sensor Backend

This guide walks through adding support for a new Sudokoo USB HID cooler model (or adding a new CPU telemetry backend).

---

## Part 1: Supporting a New Sudokoo Cooler

### 1. Identify VID, PID, and HID Interface
Plug in the cooler and inspect its USB HID descriptors:
```bash
cargo run -- --list-devices
```
Confirm `VID == 0x381C` and note the `PID`, `iface`, `usage_page`, and `usage`.

### 2. Capture & Compare Packets
Capture USB traffic (for example with Wireshark + USBPcap on Windows or `usbmon` on Linux) while the vendor app turns the display ON, updates telemetry, and turns the display OFF.

### 3. Add a Device Driver (`src/devices/<model>.rs`)
Each cooler model lives in its own self-contained file under `src/devices/` (or a folder `src/devices/<model>/mod.rs` if a complex LCD cooler needs multiple helper files) and implements [`DeviceDriver`](../src/devices/mod.rs):

```rust
use anyhow::Result;

use crate::sensors::Telemetry;

use super::{DeviceDriver, DeviceSpec, SUDOKOO_VID, TempUnit, pad_report};

pub const SPEC: DeviceSpec = DeviceSpec {
    name: "Sudokoo MyCooler",
    protocol: "mycooler",
    vid: SUDOKOO_VID,
    pid: 0x0000, // Replace with captured PID
    enabled: false, // Keep false until verified on physical hardware!
    verified: false,
    report_id: 0x10,
    report_length: 64,
    power_bar_max_w: 160,
    default_temp_unit: TempUnit::C,
    usage_page: None,
    interface_number: None,
};

pub struct MyCoolerDriver;

impl DeviceDriver for MyCoolerDriver {
    fn spec(&self) -> &'static DeviceSpec {
        &SPEC
    }

    fn init_reports(&self) -> Result<Vec<Vec<u8>>> {
        Ok(vec![pad_report(&[/* init bytes */], SPEC.report_length)?])
    }

    fn shutdown_reports(&self) -> Result<Vec<Vec<u8>>> {
        Ok(vec![pad_report(&[/* shutdown bytes */], SPEC.report_length)?])
    }

    fn encode_telemetry(&self, telemetry: &Telemetry, unit: TempUnit) -> Result<Vec<Vec<u8>>> {
        let mut pkt = vec![0u8; SPEC.report_length];
        pkt[0] = SPEC.report_id;
        // Fill protocol-specific payload + checksum bytes...
        // Multi-packet protocols (e.g., LCD frames) can push multiple Vec<u8> chunks here.
        Ok(vec![pkt])
    }
}
```

Add unit tests in `src/devices/<model>.rs` asserting **byte-for-byte parity** against real captured packets (init, telemetry in °C/°F, shutdown, and edge values).

### 4. Register the Driver in `src/devices/mod.rs`
1. Export the new module:
   ```rust
   pub mod mycooler;
   pub mod sk700v;
   ```
2. Add `&mycooler::MyCoolerDriver` to `BUILTIN_DRIVERS`:
   ```rust
   static BUILTIN_DRIVERS: &[&'static dyn DeviceDriver] = &[
       &sk700v::Sk700vDriver,
       &mycooler::MyCoolerDriver,
   ];
   ```
   `DeviceRegistry::validate()`, `CoolerDevice`, `sudokooler-tray`, and `--dry-run` all dispatch through `DeviceDriver`, so no changes to `src/main.rs` or `src/hid.rs` are needed.

### 5. Verify Before Enabling
```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```
Once verified with real hardware captures, set `enabled: true` and `verified: true` in `SPEC`.

---

## Part 2: Adding a New `SensorProvider` Backend

1. Create a module under `src/sensors/` implementing `SensorProvider`:
   ```rust
   impl SensorProvider for MySensors {
       fn read(&mut self) -> anyhow::Result<Telemetry> { ... }
       fn backend_name(&self) -> &'static str { "my-backend" }
   }
   ```
2. Declare the module (with appropriate `#[cfg(...)]` gating) in [src/sensors/mod.rs](../src/sensors/mod.rs).
3. Wire it into `default_provider()` in [src/sensors/mod.rs](../src/sensors/mod.rs).
