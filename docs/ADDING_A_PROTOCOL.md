# Adding a cooler or sensor backend

To [request support for your cooler](../README.md#contributing), include the model and any USB details you have from step 1.

If you’re writing a driver, the [SK700V driver](../src/devices/sk700v.rs) shows the packet layout, encoder, and tests in one file.

## Add a Sudokoo cooler

### 1. Identify the USB interface

Plug in your cooler. If you’ve already installed sudokooler, [list your devices](CLI.md#identify-your-cooler). If you’ve got the [source code](BUILDING.md#prerequisites) handy, run this from the repo root.

```bash
cargo run --bin sudokooler -- --list-devices
```

Look for `381C`, Sudokoo’s vendor ID. Jot down the product ID (PID), `iface`, `usage_page`, and `usage` for each matching interface. You can leave out the `path` line. This command just lists devices, so it won’t change your display.

### 2. Verify the protocol on hardware

I’d start by watching what MasterCraft sends when you turn the display on and off. Then capture a few different readings and try switching between °C and °F if your cooler supports it. USBPcap with Wireshark works on Windows, and you can use `usbmon` on Linux.

Line up the packets and see which bytes change. You’re looking for the report ID, length, field order, units, padding, and checksum. I only need the relevant report bytes in the tests. Please leave raw captures and proprietary software out of Git.

### 3. Write and test the driver

Create `src/devices/<model>.rs` and declare the module in [`src/devices/mod.rs`](../src/devices/mod.rs). Keep it out of `BUILTIN_DRIVERS` while you’re working on it. Start with `enabled: false` and `verified: false`.

Implement [`DeviceDriver`](../src/devices/mod.rs) using the values you verified for your cooler.

| Method | What it returns |
| --- | --- |
| `spec()` | A static `DeviceSpec` with `SUDOKOO_VID`, the observed PID, and the report settings. Set `usage_page` or `interface_number` if only one collection should receive writes. |
| `init_reports()` | The reports that turn on the display, in order. |
| `encode_telemetry()` | One or more reports for a [`Telemetry`](../src/sensors/mod.rs) sample and the selected `TempUnit`. |
| `shutdown_reports()` | The reports that turn off the display. |

For a fixed-length control frame, pass the captured bytes, including the report ID, to `pad_report(&frame, SPEC.report_length)?`. The registry checks the length and leading byte of each control report, even for disabled drivers.

Test the driver directly in its module. Compare complete reports byte for byte, including checksums and padding. Cover startup, shutdown, supported units, and boundary values. If a captured setting differs from the shipped default, test both. The SK700V tests do this for the 156 W and 160 W power scales.

`--dry-run` always uses the **first enabled driver**, regardless of which cooler is plugged in.

### 4. Register the verified model

Once you’ve verified the protocol on physical hardware and the packet tests pass, mark the driver verified and enabled. Add it to `BUILTIN_DRIVERS` in [`src/devices/mod.rs`](../src/devices/mod.rs). Keep the existing driver order and only enable one driver per PID.

Update the registry test to check the newly supported PID and keep the remaining unverified PIDs excluded. Add the model to [Supported hardware](../README.md#supported-hardware) and run the [project checks](BUILDING.md#run-the-checks).

In your PR, tell me which cooler you tested, what the display showed, and whether you ran into any issues.

## Add a sensor backend

1. Create a module under [`src/sensors/`](../src/sensors/) and implement [`SensorProvider`](../src/sensors/mod.rs). Return a `Telemetry` sample from `read(&mut self)` and a short backend name from `backend_name(&self)`.
2. Keep sampling history and OS handles in the provider. If the frontend needs diagnostic information, implement `status()` and `status_note()`. The [Windows provider](../src/sensors/windows/mod.rs) shows how to report partial sensor availability.
3. Declare the module under the appropriate `#[cfg(...)]` and select it in `default_provider()`. Test the conversions and fallback behavior, then run the [project checks](BUILDING.md#run-the-checks) and [preview live readings](CLI.md#check-your-sensors).
