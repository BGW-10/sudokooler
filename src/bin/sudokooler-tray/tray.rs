//! Native Win32 system tray icon, context menu, and shared runtime integration.

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context, Result};
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, MB_ICONWARNING,
    MB_OK, MSG, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
    TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY,
    WM_ENDSESSION, WM_LBUTTONUP, WM_QUERYENDSESSION, WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};
use windows::core::PCWSTR;

use sudokooler::devices::{DeviceRegistry, TempUnit};
use sudokooler::runtime::{RuntimeConfig, RuntimeControl, run_loop};

use crate::icon::NotificationIcon;
use crate::menu::{
    self, CMD_INSTALL_PAWNIO, CMD_QUIT, CMD_RESTART_ADMIN, CMD_TOGGLE_PAUSE, CMD_TOGGLE_STARTUP,
    CMD_UNIT_C, CMD_UNIT_F,
};
use crate::settings::{self, TraySettings};
use crate::startup;
use crate::state::{TrayState, apply_event, format_tooltip};
use crate::winutil::{self, OwnedHandle, to_wide_null};

const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
const WM_TRAY_UPDATE: u32 = WM_APP + 2;

/// Thread-local Win32 UI state owned by the tray message-loop thread.
struct TrayApp {
    icon: NotificationIcon,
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

/// Reads the current formatted tooltip from `app.state`, falling back if the mutex is poisoned.
fn current_tooltip(app: &TrayApp) -> String {
    match app.state.lock() {
        Ok(state) => format_tooltip(&state),
        Err(_) => "sudokooler".to_owned(),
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
fn handle_command(hwnd: HWND, cmd_id: usize) {
    // Some menu actions synchronously dispatch window messages, including WM_DESTROY.
    // Only the display settings need mutable access to APP.
    match cmd_id {
        CMD_QUIT | CMD_RESTART_ADMIN => {
            if cmd_id == CMD_QUIT || matches!(winutil::relaunch_elevated(), Ok(true)) {
                // SAFETY: hwnd belongs to the current message-loop thread.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
        }
        CMD_INSTALL_PAWNIO => {
            if let Err(err) = winutil::launch_pawnio_setup_or_website() {
                show_warning(
                    hwnd,
                    "sudokooler",
                    &format!("Could not launch PawnIO installer:\n{err:#}"),
                );
            }
        }
        CMD_TOGGLE_STARTUP => {
            let enable = !startup::is_startup_enabled();
            if let Ok(exe) = std::env::current_exe()
                && let Err(err) = startup::set_startup_enabled(enable, &exe)
            {
                show_warning(
                    hwnd,
                    "sudokooler",
                    &format!("Could not update startup task:\n{err:#}"),
                );
            }
        }
        CMD_UNIT_C | CMD_UNIT_F | CMD_TOGGLE_PAUSE => update_display_settings(cmd_id),
        _ => {}
    }
}

fn update_display_settings(cmd_id: usize) {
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
            }
            CMD_TOGGLE_PAUSE => {
                let next_paused = !app.control.is_paused();
                app.control.set_paused(next_paused);
                if let Ok(mut s) = app.state.lock() {
                    s.paused = next_paused;
                }
            }
            _ => {}
        }
    });
    update_tooltip();
}

fn update_tooltip() {
    APP.with(|cell| {
        if let Some(app) = cell.borrow().as_ref() {
            app.icon.update(&current_tooltip(app));
        }
    });
}

/// Tears down the tray icon, stops and joins the worker thread, and destroys the icon handle.
fn shutdown_app() {
    let taken = APP.with(|cell| cell.borrow_mut().take());
    if let Some(mut app) = taken {
        app.icon.remove();
        app.control.stop();
        if let Some(worker) = app.worker.take() {
            let _ = worker.join();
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
                app.icon.add(&current_tooltip(app));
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
                let snapshot = APP.with(|cell| {
                    cell.borrow().as_ref().map(|app| {
                        app.state
                            .lock()
                            .map(|state| state.clone())
                            .unwrap_or_default()
                    })
                });
                if let Some(state) = snapshot {
                    menu::show_context_menu(hwnd, &state);
                }
            }
            LRESULT(0)
        }
        WM_TRAY_UPDATE => {
            update_tooltip();
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd_id = wparam.0 & 0xFFFF;
            handle_command(hwnd, cmd_id);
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

/// Register the hidden window used for tray callbacks and session events.
fn create_message_window() -> Result<HWND> {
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
    unsafe {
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
    .context("CreateWindowExW failed")
}

/// Runs the Win32 system tray icon, background [`run_loop`] worker, and message loop.
pub fn run_tray(
    registry: DeviceRegistry,
    interval: Duration,
    initial_settings: TraySettings,
    replace: bool,
) -> Result<()> {
    // Ensure only one tray instance runs at a time (waiting briefly if `--replace` was passed).
    let Some(mutex_guard) = acquire_single_instance(replace)? else {
        return Ok(());
    };

    let hwnd = create_message_window()?;

    // Register shell taskbar-restart recovery and load the embedded tray icon.
    let taskbar_msg_name = to_wide_null("TaskbarCreated");
    // SAFETY: `taskbar_msg_name` is NUL-terminated UTF-16.
    let taskbar_created_msg = unsafe { RegisterWindowMessageW(PCWSTR(taskbar_msg_name.as_ptr())) };
    let icon = NotificationIcon::new(hwnd, WM_TRAY_CALLBACK);

    // Initialize shared runtime controls and tray state from persisted settings.
    let control = RuntimeControl::new();
    if let Some(unit) = initial_settings.temp_unit {
        control.set_temp_unit_override(Some(unit));
    }

    let initial_state = TrayState {
        temp_unit: initial_settings.temp_unit.unwrap_or_default(),
        ..Default::default()
    };
    let state = Arc::new(Mutex::new(initial_state));

    // Spawn the synchronous cooler polling loop; pass `hwnd` as `isize` since `HWND` is `!Send`.
    let worker_control = control.clone();
    let worker_state = Arc::clone(&state);
    let hwnd_raw = hwnd.0 as isize;
    let worker = std::thread::Builder::new()
        .name("sudokooler-worker".to_owned())
        .spawn(move || {
            let config = RuntimeConfig {
                interval,
                ..RuntimeConfig::default()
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

    // Install thread-local state, register the tray icon, and run the Win32 message loop.
    APP.with(|cell| {
        let app = TrayApp {
            icon,
            taskbar_created_msg,
            control,
            state,
            worker: Some(worker),
            settings: initial_settings,
            _mutex_guard: mutex_guard,
        };
        app.icon.add(&current_tooltip(&app));
        *cell.borrow_mut() = Some(app);
    });

    let mut msg = MSG::default();
    loop {
        // SAFETY: msg is writable and this thread owns the message queue.
        match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
            -1 => {
                let err = std::io::Error::last_os_error();
                shutdown_app();
                return Err(err).context("GetMessageW failed");
            }
            0 => break,
            _ => {
                // SAFETY: GetMessageW supplied a valid message.
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
    }
    shutdown_app();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quit_allows_destroy_to_take_app_and_stop_runtime() {
        let hwnd = create_message_window().unwrap();
        let control = RuntimeControl::new();
        APP.with(|cell| {
            *cell.borrow_mut() = Some(TrayApp {
                icon: NotificationIcon::new(hwnd, WM_TRAY_CALLBACK),
                taskbar_created_msg: 0,
                control: control.clone(),
                state: Default::default(),
                worker: None,
                settings: TraySettings::default(),
                _mutex_guard: OwnedHandle(Default::default()),
            });
        });

        // DestroyWindow calls wnd_proc synchronously, including WM_DESTROY.
        handle_command(hwnd, CMD_QUIT);
        assert!(!control.is_running());
        APP.with(|cell| assert!(cell.borrow().is_none()));
    }
}
