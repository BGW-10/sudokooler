//! CLI entrypoint and 1 Hz display-polling daemon for Sudokoo USB HID CPU coolers.
//!
//! Coordinates configuration loading ([`config`]), platform CPU telemetry
//! ([`sensors`]), packet encoding ([`hid::protocol`]), and safe reconnect-aware USB
//! HID transport ([`hid`]).

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::Parser;
use serde::Serialize;

use sudokooler::config::{DeviceRegistry, SUDOKOO_VID, load_registry};
use sudokooler::hid::list_sudokoo_devices;
use sudokooler::hid::protocol::{for_protocol, format_hex};
use sudokooler::runtime::{
    RuntimeConfig, RuntimeControl, RuntimeEvent, run_loop, sleep_interruptible,
};
use sudokooler::sensors::{Telemetry, default_provider};

#[derive(Debug, Parser)]
#[command(
    name = "sudokooler",
    version,
    about = "Lightweight daemon to drive digital segmented displays on Sudokoo CPU coolers"
)]
struct Cli {
    /// Enumerate detected Sudokoo (VID 0x381C) USB HID interfaces and exit.
    #[arg(long)]
    list_devices: bool,

    /// Sample live sensors and print encoded HID packets to stdout without writing to USB.
    #[arg(long)]
    dry_run: bool,

    /// Path to an override TOML device registry (defaults to built-in profiles).
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,

    /// Polling interval in milliseconds.
    #[arg(long, default_value_t = 1000)]
    interval_ms: u64,

    /// Optional sample count before exiting cleanly (0 = run until Ctrl+C).
    #[arg(long, default_value_t = 0)]
    count: usize,

    /// Emit structured JSON output for --list-devices (JSON array) and --dry-run (NDJSON lines).
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
struct DryRunSample<'a> {
    backend: &'a str,
    profile: &'a str,
    protocol: &'a str,
    telemetry: Telemetry,
    packets: Vec<String>,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let registry =
        load_registry(cli.config.as_deref()).context("failed to load Sudokoo device registry")?;

    if cli.list_devices {
        return cmd_list_devices(&registry, cli.json);
    }

    let control = RuntimeControl::new();
    let signal_control = control.clone();
    ctrlc::set_handler(move || {
        signal_control.stop();
    })
    .context("failed to install Ctrl+C signal handler")?;

    let interval = Duration::from_millis(cli.interval_ms.max(100));

    if cli.dry_run {
        return cmd_dry_run(&registry, interval, cli.count, &control, cli.json);
    }

    cmd_run_daemon(&registry, interval, cli.count, &control)
}

/// Prints every connected Sudokoo (`VID == 0x381C`) HID interface and its matching profile status.
fn cmd_list_devices(registry: &DeviceRegistry, json: bool) -> Result<()> {
    let devices = list_sudokoo_devices(registry)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&devices)?);
        return Ok(());
    }
    if devices.is_empty() {
        println!("No Sudokoo USB HID interfaces detected (VID 0x{SUDOKOO_VID:04X}).");
        return Ok(());
    }

    println!(
        "Detected {} Sudokoo HID interface(s) (VID 0x{SUDOKOO_VID:04X}):",
        devices.len()
    );
    for (idx, dev) in devices.iter().enumerate() {
        let profile_status = match (&dev.matched_profile, dev.enabled) {
            (Some(name), true) => format!("matched: {name} [enabled]"),
            (Some(name), false) => format!("matched: {name} [disabled / unverified]"),
            (None, _) => "unrecognized PID".to_string(),
        };
        let mfg = if dev.manufacturer.is_empty() {
            String::new()
        } else {
            format!(" mfg='{}'", dev.manufacturer)
        };
        println!(
            "  [{idx}] {:04X}:{:04X} iface={} usage_page=0x{:04X} usage=0x{:04X}{} product='{}' ({profile_status})\n       path={}",
            dev.vid,
            dev.pid,
            dev.interface_number,
            dev.usage_page,
            dev.usage,
            mfg,
            dev.product,
            dev.path,
        );
    }
    Ok(())
}

/// Polls live sensors and prints encoded 64-byte HID packets to stdout without touching USB.
fn cmd_dry_run(
    registry: &DeviceRegistry,
    interval: Duration,
    max_count: usize,
    control: &RuntimeControl,
    json: bool,
) -> Result<()> {
    let profile = registry
        .first_enabled()
        .context("no enabled device profiles found in registry")?;
    let mut sensors = default_provider()?;
    let protocol = for_protocol(profile.protocol);
    if !json {
        println!(
            "[dry-run] sensor backend: {} | target profile: {} ({:04X}:{:04X}, protocol: {})",
            sensors.backend_name(),
            profile.name,
            profile.vid,
            profile.pid,
            protocol.name()
        );
    }

    let mut iterations = 0usize;
    while control.is_running() {
        let telemetry = sensors.read()?;
        let reports = protocol.encode_telemetry(&telemetry, profile)?;
        if json {
            let sample = DryRunSample {
                backend: sensors.backend_name(),
                profile: &profile.name,
                protocol: protocol.name(),
                telemetry,
                packets: reports.iter().map(|pkt| format_hex(pkt)).collect(),
            };
            println!("{}", serde_json::to_string(&sample)?);
        } else {
            for (idx, packet) in reports.iter().enumerate() {
                let suffix = if reports.len() > 1 {
                    format!(" [{}/{}]", idx + 1, reports.len())
                } else {
                    String::new()
                };
                println!(
                    "[dry-run]{suffix} temp={:.1}C load={}% power={}W freq={}MHz | {}",
                    telemetry.cpu_temp_c,
                    telemetry.cpu_usage_pct,
                    telemetry.cpu_power_w,
                    telemetry.cpu_freq_mhz,
                    format_hex(packet)
                );
            }
        }

        iterations += 1;
        if max_count > 0 && iterations >= max_count {
            break;
        }
        sleep_interruptible(interval, control);
    }

    Ok(())
}

/// Connects to an allowlisted Sudokoo device and streams telemetry at `interval` until stopped.
fn cmd_run_daemon(
    registry: &DeviceRegistry,
    interval: Duration,
    max_count: usize,
    control: &RuntimeControl,
) -> Result<()> {
    let config = RuntimeConfig {
        interval,
        max_count,
        reconnect_backoff: Duration::from_secs(2),
    };

    run_loop(registry, &config, control, |event| match event {
        RuntimeEvent::Started { backend, .. } => {
            println!("[daemon] sensor backend: {backend}");
        }
        RuntimeEvent::Connected {
            device_name,
            vid,
            pid,
            protocol,
        } => {
            println!(
                "[daemon] connected to {device_name} ({vid:04X}:{pid:04X}, protocol: {protocol})"
            );
        }
        RuntimeEvent::WaitingForDevice => {
            eprintln!(
                "[daemon] waiting for an enabled Sudokoo device (VID 0x{SUDOKOO_VID:04X})..."
            );
        }
        RuntimeEvent::OpenError(err) => {
            eprintln!("[daemon] failed to open Sudokoo device: {err}; retrying in 2s");
        }
        RuntimeEvent::SensorError(err) => {
            eprintln!("[daemon] sensor read error: {err}");
        }
        RuntimeEvent::WriteError(err) => {
            eprintln!("[daemon] USB write error ({err}); dropping handle and reconnecting...");
        }
        RuntimeEvent::ShuttingDown => {
            println!("[daemon] shutting down display cleanly...");
        }
        RuntimeEvent::Telemetry { .. } | RuntimeEvent::Paused | RuntimeEvent::Resumed => {}
    })
}

#[cfg(test)]
mod tests {
    use sudokooler::hid::DetectedDevice;

    use super::*;

    #[test]
    fn dry_run_sample_serializes_to_single_line_json() {
        let sample = DryRunSample {
            backend: "mock-backend",
            profile: "Sudokoo SK700V",
            protocol: "sk700v",
            telemetry: Telemetry {
                cpu_temp_c: 47.0,
                cpu_usage_pct: 16,
                cpu_power_w: 40,
                cpu_freq_mhz: 5025,
            },
            packets: vec!["10680109".to_string()],
        };
        let line = serde_json::to_string(&sample).unwrap();
        assert!(!line.contains('\n'));
        let parsed: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(parsed["backend"], "mock-backend");
        assert_eq!(parsed["profile"], "Sudokoo SK700V");
        assert_eq!(parsed["protocol"], "sk700v");
        assert_eq!(parsed["telemetry"]["cpu_temp_c"], 47.0);
        assert_eq!(parsed["packets"][0], "10680109");
    }

    #[test]
    fn detected_devices_serialize_to_json_array() {
        let devices = vec![DetectedDevice {
            vid: 0x381C,
            pid: 0x0003,
            usage_page: 0xFF,
            usage: 0x01,
            interface_number: 0,
            manufacturer: "Sudokoo".to_string(),
            product: "SK700V".to_string(),
            path: "hid://test".to_string(),
            matched_profile: Some("Sudokoo SK700V".to_string()),
            enabled: true,
        }];
        let json = serde_json::to_string_pretty(&devices).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(parsed.is_array());
        assert_eq!(parsed[0]["vid"], 0x381C);
        assert_eq!(parsed[0]["pid"], 0x0003);
        assert_eq!(parsed[0]["matched_profile"], "Sudokoo SK700V");
        assert_eq!(parsed[0]["enabled"], true);
    }
}
