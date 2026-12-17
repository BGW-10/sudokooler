//! Native Windows system tray companion for `sudokooler`.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg_attr(not(windows), allow(dead_code))]
mod icon;
#[cfg_attr(not(windows), allow(dead_code))]
mod settings;
#[cfg_attr(not(windows), allow(dead_code))]
mod startup;
#[cfg_attr(not(windows), allow(dead_code))]
mod tray;

use std::path::PathBuf;
#[cfg(windows)]
use std::time::Duration;

use anyhow::Result;
use clap::Parser;

#[derive(Debug, Parser)]
#[command(
    name = "sudokooler-tray",
    version,
    about = "Native Windows system tray companion for Sudokoo CPU coolers"
)]
struct TrayCli {
    /// Path to an override TOML device registry (defaults to built-in profiles).
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,

    /// Polling interval in milliseconds.
    #[arg(long, default_value_t = 1000)]
    interval_ms: u64,

    /// Wait briefly for a previous instance to exit before acquiring the single-instance lock.
    #[arg(long, hide = true)]
    replace: bool,
}

fn main() -> Result<()> {
    let cli = TrayCli::parse();

    #[cfg(windows)]
    {
        use anyhow::Context;
        use sudokooler::config::load_registry;

        let registry = load_registry(cli.config.as_deref())
            .context("failed to load Sudokoo device registry")?;
        let interval = Duration::from_millis(cli.interval_ms.max(100));
        let initial_settings = settings::load();
        tray::run_tray(registry, interval, initial_settings, cli.replace)
    }

    #[cfg(not(windows))]
    {
        let _ = cli;
        println!("sudokooler-tray is only supported on Windows; use `sudokooler` on Linux.");
        Ok(())
    }
}
