# Using the command line

Got a blank display? Start by finding the cooler, then check the sensor readings. Both checks work while the tray app or system service is running.

The examples use `sudokooler` on your `PATH`. From an extracted archive, use `./sudokooler` on Linux or `.\sudokooler.exe` in Windows PowerShell. For a [source build](BUILDING.md), look in `target/release/`.

## Identify your cooler

```bash
sudokooler --list-devices
```

This lists Sudokoo USB interfaces without opening them or sending reports. A supported SK700V shows `381C:0003` and `[enabled]`. Other Sudokoo devices can appear here too. Product IDs `0001`, `0002`, `0004`, and `0005` are still unverified, so sudokooler leaves them alone.

For a [device request](https://github.com/BGW-10/sudokooler/issues/new), share the model, USB ID, `iface`, `usage_page`, and `usage` for each matching interface. You can leave out the `path` line. If nothing appears, check the cooler’s USB connection and try again.

## Check your sensors

```bash
sudokooler --dry-run --count 3
```

You’ll get three samples with temperature, load, power, clock speed, and the encoded packets. Dry runs work without a cooler and never write to USB. They use the first enabled driver in the registry, so a successful dry run only confirms that sampling and encoding work.

- **Linux** reads temperature and power from hwmon, with Intel RAPL as a power fallback. Missing or unreadable inputs can give zero readings. Usage comes from `/proc/stat` and frequency from cpufreq or `/proc/cpuinfo`.
- **Windows** gets usage and frequency from Windows performance counters. If you see `0.0°C` and `0W`, check [PawnIO setup and administrator access](BUILDING.md#windows-sensor-setup).

## Drive the display

Quit the tray app or stop the background service first so only one program controls the display. On Linux, use `sudo systemctl stop sudokooler` and restart it afterward with `sudo systemctl start sudokooler`.

```bash
sudokooler
```

The app sends an update about once a second. It waits for a supported cooler and retries every two seconds after a disconnect. Press **Ctrl+C** to stop. If connected, sudokooler sends a display-off report before closing the device.

For a short test, send ten updates half a second apart.

```bash
sudokooler --interval-ms 500 --count 10
```

The default interval is 1,000 ms. Values below 100 ms are raised to 100 ms. The default `--count 0` runs until you stop it. In live mode, only successful updates count, so waiting for a device can take longer than the requested number of intervals.

## Get JSON output

```bash
sudokooler --list-devices --json
sudokooler --dry-run --count 3 --json
```

The device list is one JSON array, or `[]` if nothing matched. A dry run writes one JSON object per sample, one per line (NDJSON). Each object contains `backend`, `profile`, `protocol`, `telemetry`, and `packets`. Temperatures in `telemetry.cpu_temp_c` are always Celsius. Each packet is a lowercase hex string.

`--json` applies only to these two commands. For live updates inside another program, see the [Rust library guide](LIBRARY.md#drive-a-connected-display).
