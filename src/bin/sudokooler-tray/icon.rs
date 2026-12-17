//! Embedded ICO resources and Windows notification-area icon lifecycle.

/// Multi-resolution (`16x16` + `32x32` 32-bit BGRA) Windows `.ico` asset.
pub const APP_ICO_BYTES: &[u8] = include_bytes!("../../../assets/sudokooler.ico");

/// Selects the raw DIB/PNG payload from an `.ico` byte slice matching `preferred_size`
/// (falling back to the first valid entry).
pub fn select_ico_entry(ico: &[u8], preferred_size: u8) -> Option<&[u8]> {
    // ICO `ICONDIR` header is 6 bytes: reserved (2), type=1 (2), image count (2).
    if ico.len() < 6 {
        return None;
    }
    let ico_type = u16::from_le_bytes([ico[2], ico[3]]);
    let count = usize::from(u16::from_le_bytes([ico[4], ico[5]]));
    if ico_type != 1 || count == 0 || ico.len() < 6 + count * 16 {
        return None;
    }

    // Each `ICONDIRENTRY` is 16 bytes starting at offset 6.
    let mut fallback: Option<&[u8]> = None;
    for idx in 0..count {
        let base = 6 + idx * 16;
        let width = ico[base];
        let size =
            u32::from_le_bytes([ico[base + 8], ico[base + 9], ico[base + 10], ico[base + 11]])
                as usize;
        let offset = u32::from_le_bytes([
            ico[base + 12],
            ico[base + 13],
            ico[base + 14],
            ico[base + 15],
        ]) as usize;

        let end = offset.checked_add(size)?;
        if end > ico.len() || size == 0 {
            continue;
        }

        let slice = &ico[offset..end];
        if width == preferred_size {
            return Some(slice);
        }
        if fallback.is_none() {
            fallback = Some(slice);
        }
    }

    fallback
}

#[cfg(windows)]
pub use notification::NotificationIcon;

#[cfg(windows)]
mod notification {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
        Shell_NotifyIconW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIconFromResourceEx, DestroyIcon, HICON, IDI_APPLICATION, LR_DEFAULTCOLOR, LoadIconW,
    };

    use super::{APP_ICO_BYTES, select_ico_entry};

    enum Icon {
        Owned(HICON),
        Shared(HICON),
    }

    impl Icon {
        fn load() -> Option<Self> {
            if let Some(entry) = select_ico_entry(APP_ICO_BYTES, 32) {
                // SAFETY: the embedded resource is a valid ICO DIB payload.
                if let Ok(icon) = unsafe {
                    CreateIconFromResourceEx(entry, true, 0x0003_0000, 32, 32, LR_DEFAULTCOLOR)
                } {
                    return Some(Self::Owned(icon));
                }
            }
            // SAFETY: Windows owns the shared fallback icon.
            unsafe { LoadIconW(None, IDI_APPLICATION) }
                .ok()
                .map(Self::Shared)
        }
    }

    impl Drop for Icon {
        fn drop(&mut self) {
            if let Self::Owned(handle) = self {
                // SAFETY: CreateIconFromResourceEx created this non-shared handle.
                unsafe {
                    let _ = DestroyIcon(*handle);
                }
            }
        }
    }

    pub struct NotificationIcon {
        hwnd: HWND,
        callback: u32,
        icon: Option<Icon>,
    }

    impl NotificationIcon {
        pub fn new(hwnd: HWND, callback: u32) -> Self {
            Self {
                hwnd,
                callback,
                icon: Icon::load(),
            }
        }

        fn data(&self) -> NOTIFYICONDATAW {
            NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: 1,
                ..Default::default()
            }
        }

        fn with_tip(&self, tip: &str) -> NOTIFYICONDATAW {
            let mut data = self.data();
            data.uFlags = NIF_TIP;
            // The zero-initialized last unit terminates the tooltip.
            for (slot, unit) in data.szTip.iter_mut().take(127).zip(tip.encode_utf16()) {
                *slot = unit;
            }
            data
        }

        pub fn add(&self, tip: &str) {
            let mut data = self.with_tip(tip);
            data.uFlags |= NIF_ICON | NIF_MESSAGE;
            data.uCallbackMessage = self.callback;
            if let Some(Icon::Owned(handle) | Icon::Shared(handle)) = &self.icon {
                data.hIcon = *handle;
            }
            // SAFETY: the window and icon outlive registration.
            unsafe {
                let _ = Shell_NotifyIconW(NIM_ADD, &data);
            }
        }

        pub fn update(&self, tip: &str) {
            // SAFETY: the payload identifies this icon and holds a terminated tooltip.
            unsafe {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &self.with_tip(tip));
            }
        }

        pub fn remove(&self) {
            // SAFETY: the window and ID identify this icon.
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &self.data());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_ico_contains_16_and_32_entries() {
        let entry_16 = select_ico_entry(APP_ICO_BYTES, 16).expect("16x16 ICO entry missing");
        let entry_32 = select_ico_entry(APP_ICO_BYTES, 32).expect("32x32 ICO entry missing");
        assert!(entry_16.len() > 40);
        assert!(entry_32.len() > entry_16.len());
    }
}
