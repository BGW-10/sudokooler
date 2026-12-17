//! Zero-dependency Linux CPU telemetry backend using sysfs and procfs.
//!
//! - **Temperature**: `/sys/class/hwmon` (`k10temp`, `zenpower`, `coretemp`, `fam15h_power`),
//!   preferring `Tctl`/`Tdie`/`Package` labels when present.
//! - **Power**: hwmon `power1_input`/`power1_average` (µW) with
//!   `/sys/class/powercap/intel-rapl:0/energy_uj` energy-delta fallback.
//! - **Usage & Frequency**: `/proc/stat` tick deltas and `cpufreq/scaling_cur_freq`
//!   (with `/proc/cpuinfo` fallback).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use super::{SensorProvider, Telemetry};

const PREFERRED_HWMON_DRIVERS: &[&str] = &["k10temp", "zenpower", "coretemp", "fam15h_power"];

/// Native Linux [`SensorProvider`] backed by `/sys/class/hwmon`, `powercap`, and `/proc/stat`.
pub struct LinuxSensors {
    temp_input: Option<PathBuf>,
    power_input: Option<PathBuf>,
    rapl: Option<RaplState>,
    prev_idle_ticks: u64,
    prev_total_ticks: u64,
}

impl LinuxSensors {
    /// Discovers sysfs sensor paths and captures initial `/proc/stat` and RAPL baselines.
    pub fn new() -> Result<Self> {
        let (temp_input, power_input) = discover_hwmon_paths();
        let rapl_path = discover_rapl_path();

        let (prev_idle_ticks, prev_total_ticks) =
            read_proc_stat_totals().context("failed to read initial /proc/stat CPU ticks")?;

        let rapl = rapl_path.map(|(path, max_uj)| RaplState::new(path, max_uj));

        // Brief baseline sleep so the very first `read()` yields non-zero CPU % and RAPL deltas.
        std::thread::sleep(Duration::from_millis(100));

        Ok(Self {
            temp_input,
            power_input,
            rapl,
            prev_idle_ticks,
            prev_total_ticks,
        })
    }

    fn read_temp_c(&self) -> f32 {
        let Some(path) = self.temp_input.as_deref() else {
            return 0.0;
        };
        read_u64_file(path)
            .map(|milli_c| (milli_c as f32) / 1000.0)
            .unwrap_or(0.0)
    }

    fn read_usage_pct(&mut self) -> u8 {
        let Ok((idle, total)) = read_proc_stat_totals() else {
            return 0;
        };

        let usage = usage_pct(self.prev_idle_ticks, self.prev_total_ticks, idle, total);
        self.prev_idle_ticks = idle;
        self.prev_total_ticks = total;
        usage
    }

    /// Computes package wattage from hwmon power inputs or RAPL energy-counter deltas.
    fn read_power_w(&mut self) -> u16 {
        // Prefer direct hwmon power sensors (µW) when available.
        if let Some(path) = self.power_input.as_deref()
            && let Ok(microwatts) = read_u64_file(path)
        {
            return ((microwatts as f64) / 1_000_000.0)
                .round()
                .clamp(0.0, 999.0) as u16;
        }

        // Fall back to `intel-rapl:0` cumulative energy (µJ) divided by elapsed time.
        self.rapl.as_mut().map_or(0, RaplState::read_power_w)
    }
}

fn usage_pct(prev_idle: u64, prev_total: u64, idle: u64, total: u64) -> u8 {
    let delta_total = total.saturating_sub(prev_total);
    if delta_total == 0 {
        return 0;
    }
    let busy = delta_total.saturating_sub(idle.saturating_sub(prev_idle));
    ((busy as f64 / delta_total as f64) * 100.0)
        .round()
        .clamp(0.0, 100.0) as u8
}

struct RaplState {
    path: PathBuf,
    max_uj: u64,
    previous: Option<(u64, Instant)>,
}

impl RaplState {
    fn new(path: PathBuf, max_uj: u64) -> Self {
        let previous = read_u64_file(&path).ok().map(|uj| (uj, Instant::now()));
        Self {
            path,
            max_uj,
            previous,
        }
    }

    fn read_power_w(&mut self) -> u16 {
        let Ok(uj) = read_u64_file(&self.path) else {
            return 0;
        };
        let now = Instant::now();
        let Some((prev_uj, prev_at)) = self.previous.replace((uj, now)) else {
            return 0;
        };
        rapl_watts(prev_uj, uj, self.max_uj, now.duration_since(prev_at))
    }
}

fn rapl_watts(prev_uj: u64, now_uj: u64, max_uj: u64, elapsed: Duration) -> u16 {
    if elapsed <= Duration::from_millis(1) {
        return 0;
    }
    let delta_uj = if now_uj >= prev_uj {
        now_uj - prev_uj
    } else if max_uj > prev_uj {
        (max_uj - prev_uj) + now_uj
    } else {
        return 0;
    };
    (delta_uj as f64 / (elapsed.as_secs_f64() * 1_000_000.0))
        .round()
        .clamp(0.0, 999.0) as u16
}

impl SensorProvider for LinuxSensors {
    fn read(&mut self) -> Result<Telemetry> {
        Ok(Telemetry {
            cpu_temp_c: self.read_temp_c(),
            cpu_usage_pct: self.read_usage_pct(),
            cpu_power_w: self.read_power_w(),
            cpu_freq_mhz: read_cpu_freq_mhz(),
        })
    }

    fn backend_name(&self) -> &'static str {
        "linux (/sys/class/hwmon + /proc/stat)"
    }
}

/// Scans `/sys/class/hwmon` for the highest-priority CPU temperature and power sysfs files.
fn discover_hwmon_paths() -> (Option<PathBuf>, Option<PathBuf>) {
    let Ok(entries) = fs::read_dir("/sys/class/hwmon") else {
        return (None, None);
    };

    // Track `(priority_index, path)` where a smaller index in `PREFERRED_HWMON_DRIVERS` wins.
    let mut best_temp: Option<(usize, PathBuf)> = None;
    let mut best_power: Option<(usize, PathBuf)> = None;

    for entry in entries.flatten() {
        let dir = entry.path();
        let Ok(name_raw) = fs::read_to_string(dir.join("name")) else {
            continue;
        };
        let name = name_raw.trim();
        let Some(priority) = PREFERRED_HWMON_DRIVERS.iter().position(|&d| d == name) else {
            continue;
        };

        if let Some(temp_path) = pick_hwmon_temp_file(&dir)
            && best_temp.as_ref().is_none_or(|(p, _)| priority < *p)
        {
            best_temp = Some((priority, temp_path));
        }

        if let Some(power_path) = pick_hwmon_power_file(&dir)
            && best_power.as_ref().is_none_or(|(p, _)| priority < *p)
        {
            best_power = Some((priority, power_path));
        }
    }

    (best_temp.map(|(_, p)| p), best_power.map(|(_, p)| p))
}

/// Selects the best temperature input inside an hwmon directory, preferring Tctl/Tdie/Package.
fn pick_hwmon_temp_file(hwmon_dir: &Path) -> Option<PathBuf> {
    for idx in 1..=8 {
        let input = hwmon_dir.join(format!("temp{idx}_input"));
        if !input.exists() {
            continue;
        }
        let label_path = hwmon_dir.join(format!("temp{idx}_label"));
        if let Ok(label) = fs::read_to_string(label_path) {
            let l = label.trim().to_ascii_lowercase();
            if l.contains("tctl") || l.contains("tdie") || l.contains("package") {
                return Some(input);
            }
        }
    }

    let fallback = hwmon_dir.join("temp1_input");
    if fallback.exists() {
        Some(fallback)
    } else {
        None
    }
}

/// Selects `power1_input` or `power1_average` from an hwmon directory, if present.
fn pick_hwmon_power_file(hwmon_dir: &Path) -> Option<PathBuf> {
    for candidate in ["power1_input", "power1_average"] {
        let path = hwmon_dir.join(candidate);
        if path.exists() {
            return Some(path);
        }
    }
    None
}

/// Discovers the Linux powercap RAPL package energy counter and its wraparound ceiling.
fn discover_rapl_path() -> Option<(PathBuf, u64)> {
    let energy = PathBuf::from("/sys/class/powercap/intel-rapl:0/energy_uj");
    if !energy.exists() {
        return None;
    }
    let max_uj = read_u64_file(Path::new(
        "/sys/class/powercap/intel-rapl:0/max_energy_range_uj",
    ))
    .unwrap_or(0);
    Some((energy, max_uj))
}

/// Reads aggregate `(idle_ticks, total_ticks)` from the first `cpu` line of `/proc/stat`.
fn read_proc_stat_totals() -> Result<(u64, u64)> {
    let content = fs::read_to_string("/proc/stat").context("failed to read /proc/stat")?;
    parse_proc_stat_totals(&content)
}

fn parse_proc_stat_totals(content: &str) -> Result<(u64, u64)> {
    let first_line = content
        .lines()
        .next()
        .context("/proc/stat is unexpectedly empty")?;

    let mut parts = first_line.split_whitespace();
    let _label = parts.next();
    let fields: Vec<u64> = parts.filter_map(|s| s.parse::<u64>().ok()).collect();
    if fields.len() < 4 {
        anyhow::bail!("unexpected /proc/stat cpu line format");
    }

    // `/proc/stat` columns: user(0), nice(1), system(2), idle(3), iowait(4), ...
    let idle = fields[3].saturating_add(fields.get(4).copied().unwrap_or(0));
    let total: u64 = fields.iter().copied().sum();
    Ok((idle, total))
}

/// Computes average CPU clock speed (MHz) from `cpufreq` sysfs, falling back to `/proc/cpuinfo`.
fn read_cpu_freq_mhz() -> u16 {
    // Prefer per-core `cpufreq/scaling_cur_freq` (kHz) when exposed by the kernel.
    if let Ok(entries) = fs::read_dir("/sys/devices/system/cpu") {
        let mut sum_khz: u64 = 0;
        let mut count: u64 = 0;

        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            let Some(cpu_idx) = name_str.strip_prefix("cpu") else {
                continue;
            };
            if cpu_idx.is_empty() || !cpu_idx.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }

            let freq_path = entry.path().join("cpufreq/scaling_cur_freq");
            if let Ok(khz) = read_u64_file(&freq_path) {
                sum_khz = sum_khz.saturating_add(khz);
                count += 1;
            }
        }

        if let Some(avg_khz) = sum_khz.checked_div(count) {
            return (avg_khz / 1000).min(u64::from(u16::MAX)) as u16;
        }
    }

    // Fall back to averaging `cpu MHz` lines from `/proc/cpuinfo` (for example in VMs).
    if let Ok(cpuinfo) = fs::read_to_string("/proc/cpuinfo") {
        let mut sum_mhz = 0.0f64;
        let mut count = 0u64;
        for line in cpuinfo.lines() {
            if let Some(rest) = line.strip_prefix("cpu MHz")
                && let Some((_, val)) = rest.split_once(':')
                && let Ok(mhz) = val.trim().parse::<f64>()
            {
                sum_mhz += mhz;
                count += 1;
            }
        }

        if count > 0 {
            return (sum_mhz / count as f64).round().clamp(0.0, u16::MAX as f64) as u16;
        }
    }

    0
}

/// Reads and parses a single unsigned integer from a sysfs/procfs file.
fn read_u64_file(path: &Path) -> Result<u64> {
    let raw = fs::read_to_string(path)?;
    Ok(raw.trim().parse::<u64>()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_stat_uses_aggregate_ticks_and_counts_iowait_as_idle() {
        assert_eq!(
            parse_proc_stat_totals("cpu  10 2 3 50 5 4 6\ncpu0 0 0 0 0").unwrap(),
            (55, 80)
        );
        assert_eq!(parse_proc_stat_totals("cpu 1 2 3 4").unwrap(), (4, 10));
        assert!(parse_proc_stat_totals("cpu 1 2").is_err());
        assert_eq!(usage_pct(55, 80, 70, 100), 25);
        assert_eq!(usage_pct(55, 80, 55, 80), 0);
        assert_eq!(usage_pct(55, 80, 5, 10), 0);
    }

    #[test]
    fn rapl_handles_wrap_missing_range_and_short_intervals() {
        let second = Duration::from_secs(1);
        assert_eq!(rapl_watts(0, 65_500_000, 0, second), 66);
        assert_eq!(rapl_watts(90_000_000, 5_000_000, 100_000_000, second), 15);
        assert_eq!(rapl_watts(90_000_000, 5_000_000, 0, second), 0);
        assert_eq!(rapl_watts(0, 5_000_000, 0, Duration::from_millis(1)), 0);
        assert_eq!(rapl_watts(0, 5_000_000, 0, Duration::from_millis(2)), 999);
    }
}
