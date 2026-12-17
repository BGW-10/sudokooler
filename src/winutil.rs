//! Shared Win32 UTF-16 and RAII handle helpers for sensors and the tray.

use windows::Win32::Foundation::{CloseHandle, HANDLE};

/// Encodes `s` as a NUL-terminated UTF-16 buffer for Win32 `*W` APIs.
pub fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// RAII wrapper around a Win32 kernel `HANDLE` so it closes automatically on drop.
pub struct OwnedHandle(pub HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an open Win32 kernel handle owned by this wrapper.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}
