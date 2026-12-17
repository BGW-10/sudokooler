//! Standalone Windows CPU sensor backend using Win32 PDH and the signed **PawnIO** kernel driver.
//!
//! - **CPU usage & effective clock speed**: collected via Win32 Performance Data Helper (PDH)
//!   `\Processor Information(_Total)\% Processor Utility` (with legacy `% Processor Time` fallback)
//!   and `Processor Frequency * (% Processor Performance / 100)`.
//! - **CPU temperature & package wattage**: collected via `\\?\GLOBALROOT\Device\PawnIO` over
//!   Win32 `DeviceIoControl` when PawnIO is installed and the process is elevated:
//!   1. **`IOCTL_PIO_LOAD_BINARY`** (`0xA1B2_2084`): loads signed `AMDFamily17.bin`
//!      (AMD Ryzen Zen 1–5 / Family 17h–1Ah) or `IntelMSR.bin` (Intel Core/Xeon), searched in:
//!      `SUDOKOOLER_PAWNIO_MODULE` -> `<exe_dir>\pawnio\<module>` ->
//!      `C:\Program Files\sudokooler\pawnio\<module>` ->
//!      `C:\Program Files\PawnIO\modules\<module>`.
//!   2. **`IOCTL_PIO_EXECUTE_FN`** (`0xA1B2_2104`): sends a 32-byte ASCII function name
//!      followed by little-endian `u64` arguments and receives little-endian `u64` results:
//!      - AMD: `ioctl_read_smn([0x00059800])` (`Tctl/Tdie`), `ioctl_read_msr([0xC0010299 | 0xC001029B])` (RAPL)
//!      - Intel: `ioctl_read_msr` on `0x01A2` (`TjMax`), `0x01B1`/`0x019C` (thermal status), and `0x0606`/`0x0611` (RAPL).
//!
//! If PawnIO is unavailable or lacks administrator rights, `WindowsSensors` degrades gracefully
//! to PDH-only (reporting `0.0°C` / `0W` and surfacing the reason via `status_note()`).

use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_SUCCESS, GENERIC_READ, GENERIC_WRITE, HANDLE,
    WAIT_ABANDONED, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW,
    PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue, PdhOpenQueryW,
};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows::core::PCWSTR;

use super::{SensorProvider, SensorStatus, Telemetry};

const PAWNIO_DEVICE_PATH: &str = r"\\?\GLOBALROOT\Device\PawnIO";
const ACCESS_PCI_MUTEX_NAME: &str = r"Global\Access_PCI";
const AMD_MODULE_FILENAME: &str = "AMDFamily17.bin";
const INTEL_MODULE_FILENAME: &str = "IntelMSR.bin";

const PAWNIO_DEVICE_TYPE: u32 = 41394u32 << 16;
const IOCTL_PIO_LOAD_BINARY: u32 = PAWNIO_DEVICE_TYPE | (0x821 << 2);
const IOCTL_PIO_EXECUTE_FN: u32 = PAWNIO_DEVICE_TYPE | (0x841 << 2);
const FN_NAME_LENGTH: usize = 32;

// AMD Family 17h-1Ah (Zen 1-5) SMN & RAPL constants (for AMDFamily17.bin)
const AMD_SMN_CUR_TEMP: u64 = 0x0005_9800;
const AMD_MSR_PWR_UNIT: u64 = 0xC001_0299;
const AMD_MSR_PKG_ENERGY_STAT: u64 = 0xC001_029B;

// Intel MSR constants (for IntelMSR.bin)
const INTEL_MSR_TEMP_TARGET: u64 = 0x0000_01A2;
const INTEL_MSR_PKG_THERM_STATUS: u64 = 0x0000_01B1;
const INTEL_MSR_THERM_STATUS: u64 = 0x0000_019C;
const INTEL_MSR_RAPL_PWR_UNIT: u64 = 0x0000_0606;
const INTEL_MSR_PKG_ENERGY_STAT: u64 = 0x0000_0611;
const DEFAULT_INTEL_TJ_MAX_C: f32 = 100.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CpuVendor {
    Amd,
    Intel,
    Other,
}

enum PawnIoCpu {
    Amd,
    Intel { tj_max_c: f32 },
}

struct RaplState {
    energy_msr: u64,
    energy_unit_j: f64,
    prev_energy_raw: u64,
    prev_at: Instant,
}

enum PawnIoBackend {
    Active {
        handle: OwnedHandle,
        cpu: PawnIoCpu,
        rapl: Option<RaplState>,
    },
    Inactive {
        status: SensorStatus,
        reason: String,
        warned: bool,
    },
}

/// Standalone Windows sensor provider combining Win32 PDH (usage & clock speed)
/// with PawnIO (`AMDFamily17.bin` / `IntelMSR.bin`) for CPU temperature & wattage.
pub struct WindowsSensors {
    pdh: PdhCpuCounters,
    pawnio: PawnIoBackend,
}

impl WindowsSensors {
    /// Initializes Win32 PDH counters and attempts to open PawnIO (`AMDFamily17.bin` or `IntelMSR.bin`).
    pub fn new() -> Result<Self> {
        let pdh = PdhCpuCounters::new()?;
        let pawnio = match init_pawnio() {
            Ok((handle, cpu, rapl)) => PawnIoBackend::Active { handle, cpu, rapl },
            Err((status, reason)) => PawnIoBackend::Inactive {
                status,
                reason,
                warned: false,
            },
        };
        Ok(Self { pdh, pawnio })
    }
}

impl SensorProvider for WindowsSensors {
    fn read(&mut self) -> Result<Telemetry> {
        let (cpu_usage_pct, cpu_freq_mhz) = self.pdh.sample()?;

        let (cpu_temp_c, cpu_power_w) = match &mut self.pawnio {
            PawnIoBackend::Active { handle, cpu, rapl } => {
                let temp_c = match *cpu {
                    PawnIoCpu::Amd => {
                        let _guard = PciMutexGuard::acquire_best_effort();
                        execute(handle, "ioctl_read_smn", &[AMD_SMN_CUR_TEMP], 1)
                            .ok()
                            .and_then(|out| out.first().copied())
                            .map(decode_amd_tctl_c)
                            .unwrap_or(0.0)
                    }
                    PawnIoCpu::Intel { tj_max_c } => read_msr(handle, INTEL_MSR_PKG_THERM_STATUS)
                        .map(|raw| decode_intel_pkg_temp_c(raw, tj_max_c))
                        .or_else(|| {
                            read_msr(handle, INTEL_MSR_THERM_STATUS)
                                .and_then(|raw| decode_intel_core_temp_c(raw, tj_max_c))
                        })
                        .unwrap_or(0.0),
                };

                let power_w = rapl
                    .as_mut()
                    .and_then(|state| {
                        let now_raw = read_msr(handle, state.energy_msr)?;
                        let now_at = Instant::now();
                        let elapsed = now_at.duration_since(state.prev_at).as_secs_f64();
                        let watts = decode_rapl_watts(
                            state.prev_energy_raw,
                            now_raw,
                            state.energy_unit_j,
                            elapsed,
                        );
                        if elapsed >= 0.05 {
                            state.prev_energy_raw = now_raw;
                            state.prev_at = now_at;
                        }
                        watts
                    })
                    .unwrap_or(0);

                (temp_c, power_w)
            }
            PawnIoBackend::Inactive { reason, warned, .. } => {
                if !*warned {
                    *warned = true;
                    eprintln!(
                        "[sensors] PawnIO inactive ({reason}); CPU temp/power will report 0."
                    );
                }
                (0.0, 0)
            }
        };

        Ok(Telemetry {
            cpu_temp_c,
            cpu_usage_pct,
            cpu_power_w,
            cpu_freq_mhz,
        })
    }

    fn backend_name(&self) -> &'static str {
        match &self.pawnio {
            PawnIoBackend::Active {
                cpu: PawnIoCpu::Amd,
                ..
            } => "windows (PawnIO AMDFamily17 + Win32 PDH)",
            PawnIoBackend::Active {
                cpu: PawnIoCpu::Intel { .. },
                ..
            } => "windows (PawnIO IntelMSR + Win32 PDH)",
            PawnIoBackend::Inactive { .. } => "windows (Win32 PDH only)",
        }
    }

    fn status(&self) -> SensorStatus {
        match &self.pawnio {
            PawnIoBackend::Active {
                cpu: PawnIoCpu::Amd,
                ..
            } => SensorStatus::PawnIoAmd,
            PawnIoBackend::Active {
                cpu: PawnIoCpu::Intel { .. },
                ..
            } => SensorStatus::PawnIoIntel,
            PawnIoBackend::Inactive { status, .. } => *status,
        }
    }

    fn status_note(&self) -> Option<&str> {
        match &self.pawnio {
            PawnIoBackend::Active { .. } => None,
            PawnIoBackend::Inactive { reason, .. } => Some(reason.as_str()),
        }
    }
}

// ----------------------------------------------------------------- Win32 PDH --

/// RAII wrapper around a Win32 kernel `HANDLE` so it closes automatically on drop.
struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an open Win32 kernel handle closed once on drop.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// RAII wrapper around a Win32 PDH query handle so it always closes on drop.
struct PdhQuery {
    handle: PDH_HQUERY,
}

impl Drop for PdhQuery {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: `self.handle` was opened by `PdhOpenQueryW` and is closed once here on drop.
            unsafe {
                let _ = PdhCloseQuery(self.handle);
            }
        }
    }
}

struct PdhCpuCounters {
    query: PdhQuery,
    usage_counter: PDH_HCOUNTER,
    base_freq_counter: Option<PDH_HCOUNTER>,
    perf_pct_counter: Option<PDH_HCOUNTER>,
}

impl PdhCpuCounters {
    fn new() -> Result<Self> {
        let mut query_handle = PDH_HQUERY::default();
        // SAFETY: `query_handle` is a valid mutable out-pointer; passing NULL selects live data.
        let status = unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query_handle) };
        if status != ERROR_SUCCESS.0 {
            return Err(anyhow!("PdhOpenQueryW failed with status 0x{status:08X}"));
        }
        let query = PdhQuery {
            handle: query_handle,
        };

        let usage_counter = add_english_counter(
            query.handle,
            "\\Processor Information(_Total)\\% Processor Utility",
        )
        .or_else(|_| add_english_counter(query.handle, "\\Processor(_Total)\\% Processor Time"))?;

        let base_freq_counter = add_english_counter(
            query.handle,
            "\\Processor Information(_Total)\\Processor Frequency",
        )
        .ok();

        let perf_pct_counter = add_english_counter(
            query.handle,
            "\\Processor Information(_Total)\\% Processor Performance",
        )
        .ok();

        // PDH rate counters require two collections separated by a short interval before
        // `PdhGetFormattedCounterValue` returns a valid sample.
        // SAFETY: `query.handle` is an open PDH query handle owned by `query`.
        let status = unsafe { PdhCollectQueryData(query.handle) };
        if status != ERROR_SUCCESS.0 {
            return Err(anyhow!(
                "initial PdhCollectQueryData failed with status 0x{status:08X}"
            ));
        }
        std::thread::sleep(Duration::from_millis(120));

        Ok(Self {
            query,
            usage_counter,
            base_freq_counter,
            perf_pct_counter,
        })
    }

    fn sample(&self) -> Result<(u8, u16)> {
        // SAFETY: `self.query.handle` remains valid for the lifetime of `self.query`.
        let status = unsafe { PdhCollectQueryData(self.query.handle) };
        if status != ERROR_SUCCESS.0 {
            return Err(anyhow!(
                "PdhCollectQueryData failed with status 0x{status:08X}"
            ));
        }

        let cpu_usage_pct = read_pdh_double(self.usage_counter)
            .unwrap_or(0.0)
            .round()
            .clamp(0.0, 100.0) as u8;

        let cpu_freq_mhz = match (self.base_freq_counter, self.perf_pct_counter) {
            (Some(base_c), Some(perf_c)) => {
                let base = read_pdh_double(base_c).unwrap_or(0.0);
                let perf = read_pdh_double(perf_c).unwrap_or(100.0);
                ((base * perf) / 100.0)
                    .round()
                    .clamp(0.0, f64::from(u16::MAX)) as u16
            }
            (Some(base_c), None) => read_pdh_double(base_c)
                .unwrap_or(0.0)
                .round()
                .clamp(0.0, f64::from(u16::MAX)) as u16,
            _ => 0,
        };

        Ok((cpu_usage_pct, cpu_freq_mhz))
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn add_english_counter(query: PDH_HQUERY, path: &str) -> Result<PDH_HCOUNTER> {
    let wide = to_wide_null(path);
    let mut counter = PDH_HCOUNTER::default();
    // SAFETY: `wide` stays alive for the duration of `PdhAddEnglishCounterW` and is NUL-terminated.
    let status = unsafe { PdhAddEnglishCounterW(query, PCWSTR(wide.as_ptr()), 0, &mut counter) };
    if status != ERROR_SUCCESS.0 {
        return Err(anyhow!(
            "PdhAddEnglishCounterW('{path}') failed with status 0x{status:08X}"
        ));
    }
    Ok(counter)
}

fn read_pdh_double(counter: PDH_HCOUNTER) -> Option<f64> {
    let mut value = PDH_FMT_COUNTERVALUE::default();
    // SAFETY: `counter` belongs to `self.query`, and `PDH_FMT_DOUBLE` populates `Anonymous.doubleValue`.
    let status = unsafe { PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE, None, &mut value) };
    if status != ERROR_SUCCESS.0 {
        return None;
    }
    // SAFETY: `status == ERROR_SUCCESS` with `PDH_FMT_DOUBLE` guarantees `doubleValue` is active.
    let v = unsafe { value.Anonymous.doubleValue };
    v.is_finite().then_some(v)
}

// ------------------------------------------------------------------- PawnIO --

fn init_pawnio()
-> std::result::Result<(OwnedHandle, PawnIoCpu, Option<RaplState>), (SensorStatus, String)> {
    let handle = open_pawnio_device()?;
    let (module_filename, cpu_kind, pwr_unit_msr, energy_msr) = match detect_cpu_vendor() {
        CpuVendor::Amd => (
            AMD_MODULE_FILENAME,
            CpuVendor::Amd,
            AMD_MSR_PWR_UNIT,
            AMD_MSR_PKG_ENERGY_STAT,
        ),
        CpuVendor::Intel => (
            INTEL_MODULE_FILENAME,
            CpuVendor::Intel,
            INTEL_MSR_RAPL_PWR_UNIT,
            INTEL_MSR_PKG_ENERGY_STAT,
        ),
        CpuVendor::Other => {
            return Err((
                SensorStatus::DriverUnavailable,
                "unsupported CPU vendor for PawnIO".to_string(),
            ));
        }
    };

    let module_path = find_module(module_filename).ok_or_else(|| {
        (
            SensorStatus::ModuleMissing,
            format!("signed PawnIO module ({module_filename}) not found in standard paths"),
        )
    })?;
    let blob = fs::read(&module_path).map_err(|e| {
        (
            SensorStatus::DriverUnavailable,
            format!("failed to read '{}': {e}", module_path.display()),
        )
    })?;
    load_binary(&handle, &blob).map_err(|e| {
        (
            SensorStatus::DriverUnavailable,
            format!("failed to load '{}': {e:#}", module_path.display()),
        )
    })?;

    let cpu = match cpu_kind {
        CpuVendor::Amd => PawnIoCpu::Amd,
        CpuVendor::Intel => {
            let tj_max_c = read_msr(&handle, INTEL_MSR_TEMP_TARGET)
                .and_then(decode_intel_tj_max_c)
                .unwrap_or(DEFAULT_INTEL_TJ_MAX_C);
            PawnIoCpu::Intel { tj_max_c }
        }
        CpuVendor::Other => unreachable!(),
    };

    let rapl = init_rapl(&handle, pwr_unit_msr, energy_msr);
    Ok((handle, cpu, rapl))
}

fn open_pawnio_device() -> std::result::Result<OwnedHandle, (SensorStatus, String)> {
    let wide = to_wide_null(PAWNIO_DEVICE_PATH);
    // SAFETY: `wide` is a NUL-terminated UTF-16 path that lives across `CreateFileW`.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    };

    match handle {
        Ok(h) if !h.is_invalid() => Ok(OwnedHandle(h)),
        Ok(_) => Err((
            SensorStatus::DriverUnavailable,
            "PawnIO returned an invalid handle".to_string(),
        )),
        Err(err) if err.code() == ERROR_ACCESS_DENIED.to_hresult() => Err((
            SensorStatus::ElevationRequired,
            "access denied opening PawnIO (run as Administrator)".to_string(),
        )),
        Err(err) => Err((
            SensorStatus::DriverUnavailable,
            format!("PawnIO driver unavailable ({})", err.message()),
        )),
    }
}

fn detect_cpu_vendor() -> CpuVendor {
    #[cfg(target_arch = "x86_64")]
    {
        let r = core::arch::x86_64::__cpuid(0);
        parse_cpu_vendor(r.ebx, r.edx, r.ecx)
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        CpuVendor::Other
    }
}

fn parse_cpu_vendor(ebx: u32, edx: u32, ecx: u32) -> CpuVendor {
    let mut vendor = [0u8; 12];
    vendor[0..4].copy_from_slice(&ebx.to_le_bytes());
    vendor[4..8].copy_from_slice(&edx.to_le_bytes());
    vendor[8..12].copy_from_slice(&ecx.to_le_bytes());
    match &vendor {
        b"AuthenticAMD" => CpuVendor::Amd,
        b"GenuineIntel" => CpuVendor::Intel,
        _ => CpuVendor::Other,
    }
}

fn find_module(filename: &str) -> Option<PathBuf> {
    if let Ok(env_val) = std::env::var("SUDOKOOLER_PAWNIO_MODULE") {
        let p = PathBuf::from(env_val);
        if p.is_file() {
            return Some(p);
        }
        let nested = p.join(filename);
        if nested.is_file() {
            return Some(nested);
        }
    }

    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        let local = exe_dir.join("pawnio").join(filename);
        if local.is_file() {
            return Some(local);
        }
    }

    let installed_default = Path::new(r"C:\Program Files\sudokooler\pawnio").join(filename);
    if installed_default.is_file() {
        return Some(installed_default);
    }

    let system_default = Path::new(r"C:\Program Files\PawnIO\modules").join(filename);
    system_default.is_file().then_some(system_default)
}

fn load_binary(handle: &OwnedHandle, blob: &[u8]) -> Result<()> {
    let len = u32::try_from(blob.len()).context("PawnIO module exceeds 4 GiB")?;
    let mut bytes_returned: u32 = 0;
    // SAFETY: `handle.0` is an open PawnIO handle; `blob` is readable for `len` bytes.
    unsafe {
        DeviceIoControl(
            handle.0,
            IOCTL_PIO_LOAD_BINARY,
            Some(blob.as_ptr().cast::<c_void>()),
            len,
            None,
            0,
            Some(&mut bytes_returned),
            None,
        )
    }
    .context("IOCTL_PIO_LOAD_BINARY failed")
}

fn execute(handle: &OwnedHandle, fn_name: &str, args: &[u64], out_len: usize) -> Result<Vec<u64>> {
    let input = build_execute_input(fn_name, args);
    let in_len = u32::try_from(input.len()).context("PawnIO input too large")?;
    let mut raw_out = vec![0u8; out_len * std::mem::size_of::<u64>()];
    let out_bytes_len = u32::try_from(raw_out.len()).context("PawnIO output too large")?;
    let mut bytes_returned: u32 = 0;

    // SAFETY: `input` and `raw_out` remain valid for `in_len` and `out_bytes_len` bytes during synchronous I/O.
    unsafe {
        DeviceIoControl(
            handle.0,
            IOCTL_PIO_EXECUTE_FN,
            Some(input.as_ptr().cast::<c_void>()),
            in_len,
            Some(raw_out.as_mut_ptr().cast::<c_void>()),
            out_bytes_len,
            Some(&mut bytes_returned),
            None,
        )
    }
    .with_context(|| format!("PawnIO function '{fn_name}' failed"))?;

    let count = (bytes_returned as usize) / std::mem::size_of::<u64>();
    let mut out = Vec::with_capacity(count);
    for chunk in raw_out[..count * 8].as_chunks::<8>().0 {
        out.push(u64::from_le_bytes(*chunk));
    }
    Ok(out)
}

fn read_msr(handle: &OwnedHandle, msr: u64) -> Option<u64> {
    execute(handle, "ioctl_read_msr", &[msr], 1)
        .ok()?
        .into_iter()
        .next()
}

fn init_rapl(handle: &OwnedHandle, pwr_unit_msr: u64, energy_msr: u64) -> Option<RaplState> {
    let pwr_unit = read_msr(handle, pwr_unit_msr)?;
    let energy_unit_exp = ((pwr_unit >> 8) & 0x1F) as i32;
    let energy_unit_j = 0.5_f64.powi(energy_unit_exp);
    let prev_energy_raw = read_msr(handle, energy_msr)?;
    Some(RaplState {
        energy_msr,
        energy_unit_j,
        prev_energy_raw,
        prev_at: Instant::now(),
    })
}

/// Best-effort mutual exclusion matching LibreHardwareMonitor's `Global\Access_PCI` mutex
/// before issuing PCI config-space SMN index/data cycles.
struct PciMutexGuard {
    handle: OwnedHandle,
    acquired: bool,
}

impl PciMutexGuard {
    fn acquire_best_effort() -> Self {
        let wide = to_wide_null(ACCESS_PCI_MUTEX_NAME);
        // SAFETY: `wide` is NUL-terminated UTF-16; ownership of the created/opened mutex handle lives in `OwnedHandle`.
        let Ok(raw_handle) = (unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())) }) else {
            return Self {
                handle: OwnedHandle(HANDLE::default()),
                acquired: false,
            };
        };

        // SAFETY: `raw_handle` is a valid mutex handle created/opened directly above.
        let wait = unsafe { WaitForSingleObject(raw_handle, 1000) };
        let acquired = wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED;
        Self {
            handle: OwnedHandle(raw_handle),
            acquired,
        }
    }
}

impl Drop for PciMutexGuard {
    fn drop(&mut self) {
        if !self.handle.0.is_invalid() && self.acquired {
            // SAFETY: We own the mutex (`WAIT_OBJECT_0` / `WAIT_ABANDONED`) and release it before `OwnedHandle` closes.
            unsafe {
                let _ = ReleaseMutex(self.handle.0);
            }
        }
    }
}

fn build_execute_input(fn_name: &str, args: &[u64]) -> Vec<u8> {
    let mut buf = vec![0u8; FN_NAME_LENGTH + std::mem::size_of_val(args)];
    let name_bytes = fn_name.as_bytes();
    let copy_len = name_bytes.len().min(FN_NAME_LENGTH - 1);
    buf[..copy_len].copy_from_slice(&name_bytes[..copy_len]);
    for (idx, &arg) in args.iter().enumerate() {
        let offset = FN_NAME_LENGTH + idx * 8;
        buf[offset..offset + 8].copy_from_slice(&arg.to_le_bytes());
    }
    buf
}

/// Decodes `SMU::THM::THM_TCON_CUR_TMP` (`0x00059800`) into °C.
fn decode_amd_tctl_c(raw_smn: u64) -> f32 {
    let raw = raw_smn as u32;
    let cur_temp = (raw >> 21) & 0x7FF;
    let range_sel = (raw >> 19) & 0x1;
    let mut temp_c = (cur_temp as f32) * 0.125;
    if range_sel == 1 {
        temp_c -= 49.0;
    }
    temp_c
}

/// Decodes `MSR_IA32_TEMPERATURE_TARGET` (`0x1A2`, bits `[23:16]`) into `TjMax` °C.
fn decode_intel_tj_max_c(raw_msr: u64) -> Option<f32> {
    let tj_max = (raw_msr >> 16) & 0xFF;
    (50..=150).contains(&tj_max).then_some(tj_max as f32)
}

/// Decodes `MSR_IA32_PACKAGE_THERM_STATUS` (`0x1B1`, bits `[22:16]`) into °C.
fn decode_intel_pkg_temp_c(raw_msr: u64, tj_max_c: f32) -> f32 {
    let delta = ((raw_msr >> 16) & 0x7F) as f32;
    (tj_max_c - delta).clamp(0.0, 150.0)
}

/// Decodes `MSR_IA32_THERM_STATUS` (`0x19C`, bit 31 valid, bits `[22:16]`) into °C.
fn decode_intel_core_temp_c(raw_msr: u64, tj_max_c: f32) -> Option<f32> {
    let valid = (raw_msr & (1u64 << 31)) != 0;
    valid.then(|| decode_intel_pkg_temp_c(raw_msr, tj_max_c))
}

/// Computes package wattage from consecutive 32-bit `MSR_PKG_ENERGY_STATUS` samples.
fn decode_rapl_watts(
    prev_raw: u64,
    now_raw: u64,
    energy_unit_j: f64,
    elapsed_secs: f64,
) -> Option<u16> {
    if elapsed_secs < 0.05 || !energy_unit_j.is_finite() || energy_unit_j <= 0.0 {
        return None;
    }
    let delta_ticks = (now_raw as u32).wrapping_sub(prev_raw as u32);
    let watts = (f64::from(delta_ticks) * energy_unit_j) / elapsed_secs;
    watts
        .is_finite()
        .then_some(watts.round().clamp(0.0, 999.0) as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cpuid_vendors() {
        assert_eq!(
            parse_cpu_vendor(
                u32::from_le_bytes(*b"Auth"),
                u32::from_le_bytes(*b"enti"),
                u32::from_le_bytes(*b"cAMD"),
            ),
            CpuVendor::Amd
        );
        assert_eq!(
            parse_cpu_vendor(
                u32::from_le_bytes(*b"Genu"),
                u32::from_le_bytes(*b"ineI"),
                u32::from_le_bytes(*b"ntel"),
            ),
            CpuVendor::Intel
        );
        assert_eq!(parse_cpu_vendor(0, 0, 0), CpuVendor::Other);
    }

    #[test]
    fn decodes_intel_tj_max_and_thermal_status() {
        assert_eq!(decode_intel_tj_max_c(100u64 << 16), Some(100.0));
        assert_eq!(decode_intel_tj_max_c(0), None);
        // TjMax 100C, delta 45 -> 55.0C
        assert!((decode_intel_pkg_temp_c(45u64 << 16, 100.0) - 55.0).abs() < 1e-5);
        // Core thermal status requires bit 31 valid
        assert_eq!(decode_intel_core_temp_c(45u64 << 16, 100.0), None);
        assert_eq!(
            decode_intel_core_temp_c((1u64 << 31) | (45u64 << 16), 100.0),
            Some(55.0)
        );
    }

    #[test]
    fn decodes_amd_tctl_with_and_without_offset() {
        // range_sel = 0, cur_temp = 440 (440 * 0.125 = 55.0 C)
        let raw_no_offset = 440u64 << 21;
        assert!((decode_amd_tctl_c(raw_no_offset) - 55.0).abs() < 1e-5);

        // range_sel = 1, cur_temp = 832 (832 * 0.125 - 49.0 = 55.0 C)
        let raw_with_offset = (832u64 << 21) | (1u64 << 19);
        assert!((decode_amd_tctl_c(raw_with_offset) - 55.0).abs() < 1e-5);
    }

    #[test]
    fn decodes_rapl_watts_including_32bit_wrap() {
        // Standard energy unit = 2^-16 J (~15.2588 uJ)
        let unit = 0.5_f64.powi(16);
        let ticks_for_65w = (65.0 / unit).round() as u64;
        assert_eq!(
            decode_rapl_watts(1000, 1000 + ticks_for_65w, unit, 1.0),
            Some(65)
        );

        // Simulate 32-bit wraparound across u32::MAX
        let prev = u32::MAX as u64 - 500;
        let now = ticks_for_65w - 501;
        assert_eq!(decode_rapl_watts(prev, now, unit, 1.0), Some(65));
    }

    #[test]
    fn builds_execute_input_with_32_byte_padded_name_and_le_args() {
        let buf = build_execute_input("ioctl_read_smn", &[0x0005_9800]);
        assert_eq!(buf.len(), 40);
        assert_eq!(&buf[..14], b"ioctl_read_smn");
        assert!(buf[14..32].iter().all(|&b| b == 0));
        assert_eq!(
            u64::from_le_bytes(buf[32..40].try_into().unwrap()),
            0x0005_9800
        );
    }
}
