//! Win32 popup menu construction and command identifiers.

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, HMENU, MENU_ITEM_FLAGS, MF_CHECKED,
    MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, SetForegroundWindow, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_RIGHTBUTTON, TrackPopupMenu,
};
use windows::core::PCWSTR;

use sudokooler::devices::TempUnit;
use sudokooler::sensors::SensorStatus;

use crate::startup;
use crate::state::{TrayState, format_sensor_line, format_status_line};
use crate::winutil::{self, to_wide_null};

pub const CMD_UNIT_C: usize = 1001;
pub const CMD_UNIT_F: usize = 1002;
pub const CMD_TOGGLE_PAUSE: usize = 1003;
pub const CMD_TOGGLE_STARTUP: usize = 1004;
pub const CMD_RESTART_ADMIN: usize = 1005;
pub const CMD_INSTALL_PAWNIO: usize = 1006;
pub const CMD_QUIT: usize = 1007;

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
pub fn show_context_menu(hwnd: HWND, snapshot: &TrayState) {
    // SAFETY: `CreatePopupMenu` creates a fresh menu destroyed below.
    let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
        return;
    };

    let startup_on = startup::is_startup_enabled();
    let elevated = winutil::is_elevated();

    append_item(
        menu,
        MF_STRING.0 | MF_GRAYED.0,
        0,
        &format_status_line(snapshot),
    );
    append_item(
        menu,
        MF_STRING.0 | MF_GRAYED.0,
        0,
        &format_sensor_line(snapshot),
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
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            Some(0),
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
    }
}
