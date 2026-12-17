//! Native Win32 system tray icon, context menu, and shared runtime integration.

// Work around Clippy false positive on `thread_local!` macro expansion when `TrayApp` implements `Drop`.
#![allow(clippy::missing_const_for_thread_local)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context, Result};
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, HICON, HMENU, MB_ICONWARNING,
    MB_OK, MENU_ITEM_FLAGS, MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG,
    MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
    SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON, TrackPopupMenu,
    TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY,
    WM_ENDSESSION, WM_LBUTTONUP, WM_QUERYENDSESSION, WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};
use windows::core::PCWSTR;

use sudokooler::devices::{DeviceRegistry, TempUnit};
use sudokooler::runtime::{RuntimeConfig, RuntimeControl, run_loop};
use sudokooler::sensors::SensorStatus;

use crate::icon;
use crate::settings::{self, TraySettings};
use crate::startup;
use crate::state::{
    TrayState, apply_event, format_sensor_line, format_status_line, format_tooltip,
};
use crate::winutil::{OwnedHandle, to_wide_null};

const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
const WM_TRAY_UPDATE: u32 = WM_APP + 2;

const CMD_UNIT_C: usize = 1001;
const CMD_UNIT_F: usize = 1002;
const CMD_TOGGLE_PAUSE: usize = 1003;
const CMD_TOGGLE_STARTUP: usize = 1004;
const CMD_RESTART_ADMIN: usize = 1005;
const CMD_INSTALL_PAWNIO: usize = 1006;
const CMD_QUIT: usize = 1007;

/// Thread-local Win32 UI state owned by the tray message-loop thread.
struct TrayApp {
    hwnd: HWND,
    hicon: Option<HICON>,
    taskbar_created_msg: u32,
    control: RuntimeControl,
    state: Arc<Mutex<TrayState>>,
    worker: Option<JoinHandle<()>>,
    settings: TraySettings,
    _mutex_guard: OwnedHandle,
}

thread_local! {
    static APP: RefCell<Option<TrayApp>> = const { RefCell::new(None) };
}

/// Copies `text` into the fixed 128-`u16` Win32 `szTip` buffer, preserving the trailing NUL.
fn copy_wide_tip(dst: &mut [u16; 128], text: &str) {
    dst.fill(0);
    for (slot, unit) in dst.iter_mut().take(127).zip(text.encode_utf16()) {
        *slot = unit;
    }
}

/// Builds a `NOTIFYICONDATAW` payload for `(hwnd, uID = 1)` with icon, callback, and tooltip.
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

/// Reads the current formatted tooltip from `app.state`, falling back if the mutex is poisoned.
fn current_tooltip(app: &TrayApp) -> String {
    match app.state.lock() {
        Ok(state) => format_tooltip(&state),
        Err(_) => "sudokooler".to_owned(),
    }
}

/// Registers the notification-area icon (`NIM_ADD`) with the Windows shell.
fn add_tray_icon(app: &TrayApp) {
    let tip = current_tooltip(app);
    let nid = make_nid(app.hwnd, app.hicon, &tip);
    // SAFETY: `nid` is initialized with valid `cbSize`, `hWnd`, and NUL-terminated `szTip`.
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

/// Updates the existing notification-area icon tooltip (`NIM_MODIFY`).
fn update_tray_tooltip(app: &TrayApp) {
    let tip = current_tooltip(app);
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

/// Unregisters the notification-area icon (`NIM_DELETE`) on shutdown.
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

/// Appends a Win32 popup menu item with `flags` and command `id`.
fn append_item(menu: HMENU, flags: u32, id: usize, label: &str) {
    let wide = to_wide_null(label);
    // SAFETY: `menu` is a valid `HMENU` and `wide` is NUL-terminated UTF-16.
    unsafe {
        let _ = AppendMenuW(menu, MENU_ITEM_FLAGS(flags), id, PCWSTR(wide.as_ptr()));
    }
}

/// Appends a checkable menu item whose checkmark reflects `checked`.
fn append_checked_item(menu: HMENU, id: usize, label: &str, checked: bool) {
    let check_flag = if checked {
        MF_CHECKED.0
    } else {
        MF_UNCHECKED.0
    };
    append_item(menu, MF_STRING.0 | check_flag, id, label);
}

/// Appends a horizontal separator line to `menu`.
fn append_separator(menu: HMENU) {
    // SAFETY: separator item ignores `lpNewItem`.
    unsafe {
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    }
}

/// Builds and displays the Win32 popup context menu at the cursor position.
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
    append_separator(menu);

    append_checked_item(
        menu,
        CMD_UNIT_C,
        "Celsius (°C)",
        snapshot.temp_unit == TempUnit::C,
    );
    append_checked_item(
        menu,
        CMD_UNIT_F,
        "Fahrenheit (°F)",
        snapshot.temp_unit == TempUnit::F,
    );
    append_checked_item(menu, CMD_TOGGLE_PAUSE, "Display Active", !snapshot.paused);
    append_separator(menu);
    append_checked_item(menu, CMD_TOGGLE_STARTUP, "Run at Startup", startup_on);

    match snapshot.sensor_status {
        Some(SensorStatus::ElevationRequired) if !elevated => {
            append_item(
                menu,
                MF_STRING.0,
                CMD_RESTART_ADMIN,
                "Restart as Administrator",
            );
        }
        Some(
            SensorStatus::ElevationRequired
            | SensorStatus::ModuleMissing
            | SensorStatus::DriverUnavailable,
        ) => {
            append_item(
                menu,
                MF_STRING.0,
                CMD_INSTALL_PAWNIO,
                "Install PawnIO Driver...",
            );
        }
        _ => {}
    }

    append_separator(menu);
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

/// Displays a modal Win32 warning dialog parented to `hwnd`.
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

/// Dispatches a `WM_COMMAND` menu selection.
///
/// UI actions that synchronously re-enter `wnd_proc` (`MessageBoxW`, `DestroyWindow`) are
/// deferred until after `APP` is no longer mutably borrowed to avoid a `RefCell` panic.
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
                    warning = Some((app.hwnd, format!("Could not update startup task:\n{err:#}")));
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

/// Tears down the tray icon, stops and joins the worker thread, and destroys the icon handle.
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

/// Win32 window procedure handling tray icon clicks, tooltip updates, and session shutdown.
unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // Re-add the tray icon if `explorer.exe` restarts and broadcasts `TaskbarCreated`.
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
            // Low-order 16 bits hold the mouse/keyboard notification event code.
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
        // Allow Windows logoff/shutdown and turn off the cooler display cleanly on exit.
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

/// Acquires the single-instance named mutex, optionally waiting up to 5s when `--replace` is set.
fn acquire_single_instance(replace: bool) -> Result<Option<OwnedHandle>> {
    let mutex_name = to_wide_null(r"Local\sudokooler_tray_single_instance");
    let max_attempts = if replace { 100 } else { 1 };

    for attempt in 0..max_attempts {
        // SAFETY: `mutex_name` is NUL-terminated UTF-16.
        let mutex = unsafe { CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr())) }
            .context("failed to create single-instance mutex")?;
        let guard = OwnedHandle(mutex);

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

/// Runs the Win32 system tray icon, background [`run_loop`] worker, and message loop.
pub fn run_tray(
    registry: DeviceRegistry,
    interval: Duration,
    initial_settings: TraySettings,
    replace: bool,
) -> Result<()> {
    // 1. Ensure only one tray instance runs at a time (waiting briefly if `--replace` was passed).
    let Some(mutex_guard) = acquire_single_instance(replace)? else {
        return Ok(());
    };

    // 2. Register and create a hidden message window for tray callbacks and session events.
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

    // 3. Register shell taskbar-restart recovery and load the embedded tray icon.
    let taskbar_msg_name = to_wide_null("TaskbarCreated");
    // SAFETY: `taskbar_msg_name` is NUL-terminated UTF-16.
    let taskbar_created_msg = unsafe { RegisterWindowMessageW(PCWSTR(taskbar_msg_name.as_ptr())) };
    let hicon = icon::load_tray_icon();

    // 4. Initialize shared runtime controls and tray state from persisted settings.
    let control = RuntimeControl::new();
    if let Some(unit) = initial_settings.temp_unit {
        control.set_temp_unit_override(Some(unit));
    }

    let initial_state = TrayState {
        temp_unit: initial_settings.temp_unit.unwrap_or_default(),
        ..Default::default()
    };
    let state = Arc::new(Mutex::new(initial_state));

    // 5. Spawn the synchronous cooler polling loop; pass `hwnd` as `isize` since `HWND` is `!Send`.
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

    // 6. Install thread-local state, register the tray icon, and run the Win32 message loop.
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
