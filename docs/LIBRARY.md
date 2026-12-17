# Using sudokooler from Rust

Want CPU readings in your own status bar, or a custom app that drives the cooler? The CLI and tray both use the same public modules in [`src/lib.rs`](../src/lib.rs). You can use them directly from another Rust project.

## Add the dependency

Follow the [build prerequisites](BUILDING.md#prerequisites) for your platform. From the directory **containing** the `sudokooler` checkout, create a sibling project.

```bash
cargo new cooler-demo
cd cooler-demo
```

Add these lines under the existing `[dependencies]` heading in `cooler-demo/Cargo.toml`.

```toml
sudokooler = { path = "../sudokooler" }
anyhow = "1"
ctrlc = "3"
```

Only the live display example needs `ctrlc`. Each example is a complete `src/main.rs` for `cooler-demo`. Pick one and run it with `cargo run`.

## Read sensors and preview a packet

This works without a cooler. It reads the host CPU once, then encodes the sample in memory without opening a USB device.

```rust
use anyhow::{Context, Result};
use sudokooler::devices::{DeviceRegistry, TempUnit, format_hex};
use sudokooler::sensors::default_provider;

fn main() -> Result<()> {
    let mut sensors = default_provider()?;
    let sample = sensors.read()?;
    println!("{}: {sample:?}", sensors.backend_name());

    let registry = DeviceRegistry::builtin()?;
    let driver = registry.first_enabled().context("no enabled driver")?;
    for report in driver.encode_telemetry(&sample, TempUnit::C)? {
        println!("{}: {}", driver.spec().name, format_hex(&report));
    }
    Ok(())
}
```

If you only need readings, stop after `sensors.read()?`. Keep the provider alive between samples so it can calculate usage and power from consecutive readings. [`Telemetry`](../src/sensors/mod.rs) holds °C, percent, watts, and MHz. Changing the display unit leaves the original sample in Celsius.

## Find a cooler without opening it

```rust
use anyhow::Result;
use sudokooler::devices::DeviceRegistry;
use sudokooler::hid::list_sudokoo_devices;

fn main() -> Result<()> {
    let registry = DeviceRegistry::builtin()?;
    for device in list_sudokoo_devices(&registry)? {
        println!(
            "{:04X}:{:04X} {} (enabled: {})",
            device.vid, device.pid, device.product, device.enabled
        );
    }
    Ok(())
}
```

An empty list means no Sudokoo interfaces were found. Discovery can list unknown products. The [HID transport](../src/hid.rs) only opens devices matching the Sudokoo vendor ID, an enabled driver, and its interface filters.

## Drive a connected display

**This example writes to the cooler.** Stop any running sudokooler service or tray app first. The loop waits for a supported cooler, sends ten successful updates, then turns the display off. Press **Ctrl+C** to stop early, even while waiting for hardware.

```rust
use anyhow::Result;
use sudokooler::devices::DeviceRegistry;
use sudokooler::runtime::{RuntimeConfig, RuntimeControl, run_loop};

fn main() -> Result<()> {
    let registry = DeviceRegistry::builtin()?;
    let config = RuntimeConfig {
        max_count: 10,
        ..RuntimeConfig::default()
    };
    let control = RuntimeControl::new();
    let stop = control.clone();
    ctrlc::set_handler(move || stop.stop())?;

    run_loop(&registry, &config, &control, |event| {
        println!("{event:?}");
    })
}
```

[`run_loop`](../src/runtime.rs) blocks the calling thread. By default it polls once a second, retries a missing or disconnected device every two seconds, and runs indefinitely (`max_count: 0`). If the sensor provider can’t start, the function returns an error. The callback receives `RuntimeEvent` values for connection changes, readings, and recoverable errors.

For a GUI, run the loop on a worker thread and keep a clone of `RuntimeControl` on the UI thread. Call `set_paused(true)` to turn off the display and release the handle, then `set_paused(false)` to reconnect. Use `set_temp_unit_override(Some(TempUnit::F))` for Fahrenheit or `None` to restore the device default. On exit, call `stop()` and join the worker so it can send the shutdown report.

For tests or a custom sensor source, see [`run_loop_with` and its mock transports](../src/runtime.rs). To browse the full API locally, run `cargo doc --lib --no-deps --open` from the sudokooler checkout.
