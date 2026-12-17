//! Native Windows system tray companion for `sudokooler`.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[allow(dead_code)]
mod icon;
#[allow(dead_code)]
mod settings;
#[allow(dead_code)]
mod startup;

fn main() {
    println!("sudokooler-tray placeholder");
}
