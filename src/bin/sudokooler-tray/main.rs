//! Native Windows system tray companion for `sudokooler`.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg_attr(not(windows), allow(dead_code))]
mod icon;
#[cfg(windows)]
mod menu;
#[cfg_attr(not(windows), allow(dead_code))]
mod settings;
#[cfg_attr(not(windows), allow(dead_code))]
mod startup;
#[cfg_attr(not(windows), allow(dead_code))]
mod state;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod winutil;

use sudokooler::runtime::RuntimeConfig;

use anyhow::Result;
use clap::Parser;

#[derive(Debug, Parser)]
#[command(
    name = "sudokooler-tray",
    version,
    about = "Native Windows system tray companion for Sudokoo CPU coolers"
)]
struct TrayCli {
    /// Polling interval in milliseconds.
    #[arg(long, default_value_t = RuntimeConfig::DEFAULT_INTERVAL_MS)]
    interval_ms: u64,

    /// Wait briefly for a previous instance to exit before acquiring the single-instance lock.
    #[arg(long, hide = true)]
    replace: bool,

    /// Register the Windows logon Scheduled Task for this executable and exit (used by the installer).
    #[arg(long, hide = true, conflicts_with = "uninstall_startup")]
    install_startup: bool,

    /// Remove the Windows logon Scheduled Task and exit (used by the installer/uninstaller).
    #[arg(long, hide = true, conflicts_with = "install_startup")]
    uninstall_startup: bool,
}

fn main() -> Result<()> {
    let cli = TrayCli::parse();

    #[cfg(windows)]
    {
        use anyhow::Context;
        use sudokooler::devices::DeviceRegistry;

        if cli.install_startup || cli.uninstall_startup {
            let exe =
                std::env::current_exe().context("cannot determine current executable path")?;
            return startup::set_startup_enabled(cli.install_startup, &exe);
        }

        let registry =
            DeviceRegistry::builtin().context("failed to load Sudokoo device registry")?;
        let interval = RuntimeConfig::polling_interval(cli.interval_ms);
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
