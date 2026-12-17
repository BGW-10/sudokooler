//! Native Win32 system tray icon, context menu, and shared runtime integration.

use sudokooler::config::TempUnit;
use sudokooler::runtime::RuntimeEvent;
use sudokooler::sensors::Telemetry;

/// Snapshot of live daemon/cooler status displayed in the tray tooltip and menu.
#[derive(Debug, Clone, Default)]
pub struct TrayState {
    pub backend: Option<&'static str>,
    pub status_note: Option<String>,
    pub device_name: Option<String>,
    pub latest_telemetry: Option<Telemetry>,
    pub temp_unit: TempUnit,
    pub connected: bool,
    pub paused: bool,
    pub last_error: Option<String>,
}

/// Applies a [`RuntimeEvent`] from the worker thread to `state`.
pub fn apply_event(state: &mut TrayState, event: RuntimeEvent) {
    match event {
        RuntimeEvent::Started {
            backend,
            status_note,
        } => {
            state.backend = Some(backend);
            state.status_note = status_note;
        }
        RuntimeEvent::Connected { device_name, .. } => {
            state.device_name = Some(device_name);
            state.connected = true;
            state.last_error = None;
        }
        RuntimeEvent::WaitingForDevice => {
            state.connected = false;
            state.latest_telemetry = None;
            state.last_error = None;
        }
        RuntimeEvent::OpenError(err) => {
            state.connected = false;
            state.last_error = Some(err);
        }
        RuntimeEvent::Telemetry {
            device_name,
            telemetry,
            temp_unit,
        } => {
            state.device_name = Some(device_name);
            state.latest_telemetry = Some(telemetry);
            state.temp_unit = temp_unit;
            state.connected = true;
            state.last_error = None;
        }
        RuntimeEvent::Paused => {
            state.paused = true;
            state.connected = false;
            state.latest_telemetry = None;
        }
        RuntimeEvent::Resumed => {
            state.paused = false;
        }
        RuntimeEvent::SensorError(err) => {
            state.last_error = Some(err);
        }
        RuntimeEvent::WriteError(err) => {
            state.connected = false;
            state.latest_telemetry = None;
            state.last_error = Some(err);
        }
        RuntimeEvent::ShuttingDown => {
            state.connected = false;
        }
    }
}

fn display_temp(temp_c: f32, unit: TempUnit) -> (f32, &'static str) {
    match unit {
        TempUnit::C => (temp_c, "°C"),
        TempUnit::F => (temp_c * 9.0 / 5.0 + 32.0, "°F"),
    }
}

/// Formats the tray hover tooltip (clamped to 127 chars for `NOTIFYICONDATAW.szTip`).
pub fn format_tooltip(state: &TrayState) -> String {
    let raw = if state.paused {
        "sudokooler — Display Paused".to_owned()
    } else if let Some(t) = state.latest_telemetry {
        let (temp, unit) = display_temp(t.cpu_temp_c, state.temp_unit);
        format!(
            "sudokooler — {temp:.1}{unit} | {}W | {}% | {} MHz",
            t.cpu_power_w, t.cpu_usage_pct, t.cpu_freq_mhz
        )
    } else if let Some(err) = &state.last_error {
        format!("sudokooler — {err}")
    } else {
        "sudokooler — Waiting for cooler...".to_owned()
    };

    raw.chars().take(127).collect()
}

/// Formats the top disabled status line in the tray popup menu.
pub fn format_status_line(state: &TrayState) -> String {
    if state.paused {
        return "Status: Display Paused".to_owned();
    }
    if let Some(t) = state.latest_telemetry {
        let (temp, unit) = display_temp(t.cpu_temp_c, state.temp_unit);
        let name = state.device_name.as_deref().unwrap_or("Cooler");
        return format!(
            "{name}: {temp:.1}{unit} · {}W · {}% · {} MHz",
            t.cpu_power_w, t.cpu_usage_pct, t.cpu_freq_mhz
        );
    }
    if let Some(err) = &state.last_error {
        return format!("Error: {err}");
    }
    "Status: Waiting for cooler...".to_owned()
}

/// Formats a concise human-readable sensor backend line for the tray popup menu.
pub fn format_sensor_line(state: &TrayState) -> String {
    match (state.backend, state.status_note.as_deref()) {
        (Some(b), _) if b.contains("PawnIO AMDFamily17") => "Sensors: PawnIO (AMD)".to_owned(),
        (Some(b), _) if b.contains("PawnIO IntelMSR") => "Sensors: PawnIO (Intel)".to_owned(),
        (Some(b), _) if b.contains("PawnIO") => "Sensors: PawnIO".to_owned(),
        (Some(b), Some(note)) if b.contains("HWiNFO64") => {
            if note.contains("access denied") {
                "Sensors: HWiNFO64 / PDH (PawnIO needs Admin)".to_owned()
            } else if note.contains("module") {
                "Sensors: HWiNFO64 / PDH (PawnIO module missing)".to_owned()
            } else {
                "Sensors: HWiNFO64 / PDH (PawnIO not installed)".to_owned()
            }
        }
        (Some(b), None) if b.contains("HWiNFO64") => "Sensors: HWiNFO64 / PDH".to_owned(),
        (Some(b), _) => format!("Sensors: {b}"),
        (None, _) => "Sensors: initializing...".to_owned(),
    }
}

#[cfg(windows)]
mod win32 {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::Duration;

    use anyhow::{Context, Result};
    use windows::Win32::Foundation::{
        ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
        Shell_NotifyIconW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
        DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, HICON, HMENU, IMAGE_ICON,
        LR_DEFAULTSIZE, LR_SHARED, LoadImageW, MB_ICONWARNING, MB_OK, MF_CHECKED, MF_GRAYED,
        MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, MessageBoxW, PostMessageW, PostQuitMessage,
        RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, TPM_BOTTOMALIGN,
        TPM_LEFTALIGN, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE, WM_APP,
        WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_ENDSESSION, WM_LBUTTONUP, WM_QUERYENDSESSION,
        WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPEDWINDOW,
    };
    use windows::core::PCWSTR;

    use sudokooler::config::{DeviceRegistry, TempUnit};
    use sudokooler::runtime::{RuntimeConfig, RuntimeControl, run_loop};

    use crate::icon;
    use crate::settings::{self, TraySettings};
    use crate::startup;

    use super::{TrayState, apply_event, format_sensor_line, format_status_line, format_tooltip};

    const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
    const WM_TRAY_UPDATE: u32 = WM_APP + 2;

    const CMD_UNIT_C: usize = 1001;
    const CMD_UNIT_F: usize = 1002;
    const CMD_TOGGLE_PAUSE: usize = 1003;
    const CMD_TOGGLE_STARTUP: usize = 1004;
    const CMD_RESTART_ADMIN: usize = 1005;
    const CMD_INSTALL_PAWNIO: usize = 1006;
    const CMD_QUIT: usize = 1007;

    struct TrayApp {
        hwnd: HWND,
        hicon: Option<HICON>,
        taskbar_created_msg: u32,
        control: RuntimeControl,
        state: Arc<Mutex<TrayState>>,
        worker: Option<JoinHandle<()>>,
        settings: TraySettings,
        _mutex_guard: MutexGuard,
    }

    thread_local! {
        #[allow(clippy::missing_const_for_thread_local)]
        static APP: RefCell<Option<TrayApp>> = const { RefCell::new(None) };
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn copy_wide_tip(dst: &mut [u16; 128], text: &str) {
        dst.fill(0);
        for (slot, unit) in dst.iter_mut().take(127).zip(text.encode_utf16()) {
            *slot = unit;
        }
    }

    fn make_nid(hwnd: HWND, hicon: Option<HICON>, tip: &str) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAY_CALLBACK,
            hIcon: hicon.unwrap_or_default(),
            ..Default::default()
        };
        copy_wide_tip(&mut nid.szTip, tip);
        nid
    }

    fn add_tray_icon(app: &TrayApp) {
        let tip = app
            .state
            .lock()
            .map(|s| format_tooltip(&s))
            .unwrap_or_else(|_| "sudokooler".to_owned());
        let nid = make_nid(app.hwnd, app.hicon, &tip);
        // SAFETY: `nid` is initialized with valid `cbSize`, `hWnd`, and NUL-terminated `szTip`.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        }
    }

    fn update_tray_tooltip(app: &TrayApp) {
        let tip = app
            .state
            .lock()
            .map(|s| format_tooltip(&s))
            .unwrap_or_else(|_| "sudokooler".to_owned());
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: app.hwnd,
            uID: 1,
            uFlags: NIF_TIP,
            ..Default::default()
        };
        copy_wide_tip(&mut nid.szTip, &tip);
        // SAFETY: `nid` is initialized with valid `cbSize`, `hWnd`, and NUL-terminated `szTip`.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn remove_tray_icon(hwnd: HWND) {
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            ..Default::default()
        };
        // SAFETY: `nid` identifies the registered icon `(hwnd, 1)`.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }

    fn append_item(menu: HMENU, flags: u32, id: usize, label: &str) {
        let wide = to_wide_null(label);
        // SAFETY: `menu` is a valid `HMENU` and `wide` is NUL-terminated UTF-16.
        unsafe {
            let _ = AppendMenuW(
                menu,
                windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS(flags),
                id,
                PCWSTR(wide.as_ptr()),
            );
        }
    }

    fn show_context_menu(app: &TrayApp) {
        // SAFETY: `CreatePopupMenu` creates a fresh menu destroyed below.
        let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
            return;
        };

        let snapshot = app.state.lock().map(|s| s.clone()).unwrap_or_default();
        let startup_on = startup::is_startup_enabled();
        let elevated = startup::is_elevated();

        append_item(
            menu,
            MF_STRING.0 | MF_GRAYED.0,
            0,
            &format_status_line(&snapshot),
        );
        append_item(
            menu,
            MF_STRING.0 | MF_GRAYED.0,
            0,
            &format_sensor_line(&snapshot),
        );
        // SAFETY: separator item ignores `lpNewItem`.
        unsafe {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        }

        let c_flag = if snapshot.temp_unit == TempUnit::C {
            MF_CHECKED.0
        } else {
            MF_UNCHECKED.0
        };
        let f_flag = if snapshot.temp_unit == TempUnit::F {
            MF_CHECKED.0
        } else {
            MF_UNCHECKED.0
        };
        let active_flag = if !snapshot.paused {
            MF_CHECKED.0
        } else {
            MF_UNCHECKED.0
        };
        let startup_flag = if startup_on {
            MF_CHECKED.0
        } else {
            MF_UNCHECKED.0
        };

        append_item(menu, MF_STRING.0 | c_flag, CMD_UNIT_C, "Celsius (°C)");
        append_item(menu, MF_STRING.0 | f_flag, CMD_UNIT_F, "Fahrenheit (°F)");
        append_item(
            menu,
            MF_STRING.0 | active_flag,
            CMD_TOGGLE_PAUSE,
            "Display Active",
        );
        // SAFETY: separator item.
        unsafe {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        }
        append_item(
            menu,
            MF_STRING.0 | startup_flag,
            CMD_TOGGLE_STARTUP,
            "Run at Startup",
        );

        if let Some(note) = snapshot.status_note.as_deref() {
            if !elevated && note.contains("access denied") {
                append_item(
                    menu,
                    MF_STRING.0,
                    CMD_RESTART_ADMIN,
                    "Restart as Administrator",
                );
            } else {
                append_item(
                    menu,
                    MF_STRING.0,
                    CMD_INSTALL_PAWNIO,
                    "Install PawnIO Driver...",
                );
            }
        }

        // SAFETY: separator item.
        unsafe {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        }
        append_item(menu, MF_STRING.0, CMD_QUIT, "Quit");

        let mut pt = POINT::default();
        // SAFETY: `pt` is a valid out-pointer; `SetForegroundWindow` + `TrackPopupMenu` is standard Win32 tray menu handling.
        unsafe {
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(app.hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                Some(0),
                app.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
        }
    }

    fn show_warning(hwnd: HWND, title: &str, body: &str) {
        let t = to_wide_null(title);
        let b = to_wide_null(body);
        // SAFETY: `t` and `b` are NUL-terminated UTF-16 strings.
        unsafe {
            let _ = MessageBoxW(
                Some(hwnd),
                PCWSTR(b.as_ptr()),
                PCWSTR(t.as_ptr()),
                MB_OK | MB_ICONWARNING,
            );
        }
    }

    fn handle_command(cmd_id: usize) {
        let mut should_destroy = false;
        let mut restart_admin = false;
        let mut warning: Option<(HWND, String)> = None;

        APP.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let Some(app) = borrow.as_mut() else {
                return;
            };

            match cmd_id {
                CMD_UNIT_C | CMD_UNIT_F => {
                    let unit = if cmd_id == CMD_UNIT_C {
                        TempUnit::C
                    } else {
                        TempUnit::F
                    };
                    app.control.set_temp_unit_override(Some(unit));
                    if let Ok(mut s) = app.state.lock() {
                        s.temp_unit = unit;
                    }
                    app.settings.temp_unit = Some(unit);
                    let _ = settings::save(&app.settings);
                    update_tray_tooltip(app);
                }
                CMD_TOGGLE_PAUSE => {
                    let next_paused = !app.control.is_paused();
                    app.control.set_paused(next_paused);
                    if let Ok(mut s) = app.state.lock() {
                        s.paused = next_paused;
                    }
                    update_tray_tooltip(app);
                }
                CMD_TOGGLE_STARTUP => {
                    let enable = !startup::is_startup_enabled();
                    if let Ok(exe) = std::env::current_exe()
                        && let Err(err) = startup::set_startup_enabled(enable, &exe)
                    {
                        warning =
                            Some((app.hwnd, format!("Could not update startup task:\n{err:#}")));
                    }
                }
                CMD_RESTART_ADMIN => {
                    restart_admin = true;
                }
                CMD_INSTALL_PAWNIO => {
                    if let Err(err) = startup::launch_pawnio_setup_or_website() {
                        warning = Some((
                            app.hwnd,
                            format!("Could not launch PawnIO installer:\n{err:#}"),
                        ));
                    }
                }
                CMD_QUIT => {
                    should_destroy = true;
                }
                _ => {}
            }
        });

        if let Some((hwnd, msg)) = warning {
            show_warning(hwnd, "sudokooler", &msg);
        }

        if restart_admin && let Ok(true) = startup::relaunch_elevated() {
            should_destroy = true;
        }

        if should_destroy {
            APP.with(|cell| {
                if let Some(app) = cell.borrow().as_ref() {
                    // SAFETY: `app.hwnd` is our message window.
                    unsafe {
                        let _ = DestroyWindow(app.hwnd);
                    }
                }
            });
        }
    }

    fn shutdown_app() {
        let taken = APP.with(|cell| cell.borrow_mut().take());
        if let Some(mut app) = taken {
            remove_tray_icon(app.hwnd);
            app.control.stop();
            if let Some(worker) = app.worker.take() {
                let _ = worker.join();
            }
            if let Some(hicon) = app.hicon {
                // SAFETY: `hicon` was created via `CreateIconFromResourceEx` or `LoadIconW`.
                unsafe {
                    let _ = DestroyIcon(hicon);
                }
            }
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let taskbar_created = APP.with(|cell| {
            cell.borrow()
                .as_ref()
                .map_or(0, |app| app.taskbar_created_msg)
        });
        if taskbar_created != 0 && msg == taskbar_created {
            APP.with(|cell| {
                if let Some(app) = cell.borrow().as_ref() {
                    add_tray_icon(app);
                }
            });
            return LRESULT(0);
        }

        match msg {
            WM_TRAY_CALLBACK => {
                let event_code = (lparam.0 as u32) & 0xFFFF;
                if event_code == WM_RBUTTONUP
                    || event_code == WM_CONTEXTMENU
                    || event_code == WM_LBUTTONUP
                {
                    APP.with(|cell| {
                        if let Some(app) = cell.borrow().as_ref() {
                            show_context_menu(app);
                        }
                    });
                }
                LRESULT(0)
            }
            WM_TRAY_UPDATE => {
                APP.with(|cell| {
                    if let Some(app) = cell.borrow().as_ref() {
                        update_tray_tooltip(app);
                    }
                });
                LRESULT(0)
            }
            WM_COMMAND => {
                let cmd_id = wparam.0 & 0xFFFF;
                handle_command(cmd_id);
                LRESULT(0)
            }
            WM_QUERYENDSESSION => LRESULT(1),
            WM_ENDSESSION => {
                if wparam.0 != 0 {
                    shutdown_app();
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                shutdown_app();
                // SAFETY: terminates the thread's Win32 message loop.
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            // SAFETY: delegates unhandled messages to `DefWindowProcW`.
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    struct MutexGuard(HANDLE);

    impl Drop for MutexGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` was created by `CreateMutexW`.
                unsafe {
                    let _ = windows::Win32::Foundation::CloseHandle(self.0);
                }
            }
        }
    }

    fn acquire_single_instance(replace: bool) -> Result<Option<MutexGuard>> {
        let mutex_name = to_wide_null(r"Local\sudokooler_tray_single_instance");
        let max_attempts = if replace { 100 } else { 1 };
        for attempt in 0..max_attempts {
            // SAFETY: `mutex_name` is NUL-terminated UTF-16.
            let mutex = unsafe { CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr())) }
                .context("failed to create single-instance mutex")?;
            let guard = MutexGuard(mutex);
            // SAFETY: `GetLastError` reads the calling thread's error state set by `CreateMutexW`.
            if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
                return Ok(Some(guard));
            }
            drop(guard);
            if attempt + 1 < max_attempts {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        Ok(None)
    }

    pub fn run_tray(
        registry: DeviceRegistry,
        interval: Duration,
        initial_settings: TraySettings,
        replace: bool,
    ) -> Result<()> {
        let Some(mutex_guard) = acquire_single_instance(replace)? else {
            return Ok(());
        };

        let class_name = to_wide_null("SudokoolerTrayWindow");
        let title = to_wide_null("sudokooler");
        // SAFETY: `GetModuleHandleW(None)` retrieves the current process HMODULE.
        let hmodule = unsafe { GetModuleHandleW(None) }.context("GetModuleHandleW failed")?;
        let hinstance = HINSTANCE(hmodule.0);

        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        // SAFETY: `wc` is valid for the lifetime of the registration call.
        let atom = unsafe { RegisterClassW(&wc) };
        if atom == 0 {
            anyhow::bail!("RegisterClassW failed");
        }

        // SAFETY: creates a hidden message-only-style top-level window for tray & session events.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinstance),
                None,
            )
        }
        .context("CreateWindowExW failed")?;

        let taskbar_msg_name = to_wide_null("TaskbarCreated");
        // SAFETY: `taskbar_msg_name` is NUL-terminated UTF-16.
        let taskbar_created_msg =
            unsafe { RegisterWindowMessageW(PCWSTR(taskbar_msg_name.as_ptr())) };

        // Load embedded icon (or system fallback via `LoadImageW` if resource creation fails).
        let hicon = icon::load_tray_icon().or_else(|| {
            // SAFETY: system icon load fallback.
            unsafe {
                LoadImageW(
                    None,
                    windows::Win32::UI::WindowsAndMessaging::IDI_APPLICATION,
                    IMAGE_ICON,
                    0,
                    0,
                    LR_DEFAULTSIZE | LR_SHARED,
                )
            }
            .ok()
            .map(|h| HICON(h.0))
        });

        let control = RuntimeControl::new();
        if let Some(unit) = initial_settings.temp_unit {
            control.set_temp_unit_override(Some(unit));
        }

        let initial_state = TrayState {
            temp_unit: initial_settings.temp_unit.unwrap_or_default(),
            ..Default::default()
        };
        let state = Arc::new(Mutex::new(initial_state));

        let worker_control = control.clone();
        let worker_state = Arc::clone(&state);
        let hwnd_raw = hwnd.0 as isize;
        let worker = std::thread::Builder::new()
            .name("sudokooler-worker".to_owned())
            .spawn(move || {
                let config = RuntimeConfig {
                    interval,
                    max_count: 0,
                    reconnect_backoff: Duration::from_secs(2),
                };
                let _ = run_loop(&registry, &config, &worker_control, |event| {
                    if let Ok(mut s) = worker_state.lock() {
                        apply_event(&mut s, event);
                    }
                    let target = HWND(hwnd_raw as *mut c_void);
                    // SAFETY: `PostMessageW` safely queues a custom notification to the UI thread.
                    unsafe {
                        let _ = PostMessageW(Some(target), WM_TRAY_UPDATE, WPARAM(0), LPARAM(0));
                    }
                });
            })
            .context("failed to spawn sudokooler worker thread")?;

        APP.with(|cell| {
            let app = TrayApp {
                hwnd,
                hicon,
                taskbar_created_msg,
                control,
                state,
                worker: Some(worker),
                settings: initial_settings,
                _mutex_guard: mutex_guard,
            };
            add_tray_icon(&app);
            *cell.borrow_mut() = Some(app);
        });

        let mut msg = MSG::default();
        // SAFETY: standard Win32 message loop until `WM_QUIT` (`GetMessageW` returns 0 or -1).
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        Ok(())
    }
}

#[cfg(windows)]
pub use win32::run_tray;

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_telemetry() -> Telemetry {
        Telemetry {
            cpu_temp_c: 47.0,
            cpu_usage_pct: 16,
            cpu_power_w: 40,
            cpu_freq_mhz: 5025,
        }
    }

    #[test]
    fn formats_tooltip_in_celsius_and_fahrenheit_within_limit() {
        let mut state = TrayState::default();
        apply_event(
            &mut state,
            RuntimeEvent::Telemetry {
                device_name: "Sudokoo SK700V".to_owned(),
                telemetry: sample_telemetry(),
                temp_unit: TempUnit::C,
            },
        );
        let tip_c = format_tooltip(&state);
        assert!(tip_c.contains("47.0°C"));
        assert!(tip_c.contains("40W"));
        assert!(tip_c.chars().count() <= 127);

        state.temp_unit = TempUnit::F;
        let tip_f = format_tooltip(&state);
        assert!(tip_f.contains("116.6°F"));

        state.last_error = Some("x".repeat(200));
        state.latest_telemetry = None;
        assert_eq!(format_tooltip(&state).chars().count(), 127);
    }

    #[test]
    fn formats_paused_and_waiting_states() {
        let mut state = TrayState::default();
        assert_eq!(format_tooltip(&state), "sudokooler — Waiting for cooler...");
        assert_eq!(format_status_line(&state), "Status: Waiting for cooler...");

        apply_event(&mut state, RuntimeEvent::Paused);
        assert_eq!(format_tooltip(&state), "sudokooler — Display Paused");
        assert_eq!(format_status_line(&state), "Status: Display Paused");
    }

    #[test]
    fn formats_sensor_line_for_pawnio_and_hwinfo() {
        let mut state = TrayState::default();
        assert_eq!(format_sensor_line(&state), "Sensors: initializing...");

        apply_event(
            &mut state,
            RuntimeEvent::Started {
                backend: "windows (PawnIO AMDFamily17 + Win32 PDH)",
                status_note: None,
            },
        );
        assert_eq!(format_sensor_line(&state), "Sensors: PawnIO (AMD)");

        apply_event(
            &mut state,
            RuntimeEvent::Started {
                backend: "windows (PawnIO IntelMSR + Win32 PDH)",
                status_note: None,
            },
        );
        assert_eq!(format_sensor_line(&state), "Sensors: PawnIO (Intel)");

        apply_event(
            &mut state,
            RuntimeEvent::Started {
                backend: "windows (HWiNFO64 shared memory + Win32 PDH)",
                status_note: Some("access denied opening PawnIO (run as Administrator)".to_owned()),
            },
        );
        assert_eq!(
            format_sensor_line(&state),
            "Sensors: HWiNFO64 / PDH (PawnIO needs Admin)"
        );

        apply_event(
            &mut state,
            RuntimeEvent::Started {
                backend: "windows (HWiNFO64 shared memory + Win32 PDH)",
                status_note: Some(
                    "signed PawnIO module (AMDFamily17.bin) not found in standard paths".to_owned(),
                ),
            },
        );
        assert_eq!(
            format_sensor_line(&state),
            "Sensors: HWiNFO64 / PDH (PawnIO module missing)"
        );
    }
}
