//! Embedded application icon and ICO entry loader.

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

/// Loads the embedded tray `HICON` (or falls back to the default application icon).
#[cfg(windows)]
pub fn load_tray_icon() -> Option<windows::Win32::UI::WindowsAndMessaging::HICON> {
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIconFromResourceEx, IDI_APPLICATION, LR_DEFAULTCOLOR, LoadIconW,
    };

    if let Some(entry) = select_ico_entry(APP_ICO_BYTES, 32) {
        // `0x0003_0000` is the required Win32 `dwVersion` constant for icon resources.
        // SAFETY: `entry` is a valid ICO DIB image payload embedded at compile time.
        if let Ok(icon) =
            unsafe { CreateIconFromResourceEx(entry, true, 0x0003_0000, 32, 32, LR_DEFAULTCOLOR) }
        {
            return Some(icon);
        }
    }

    // SAFETY: `IDI_APPLICATION` is a standard system icon resource.
    unsafe { LoadIconW(None, IDI_APPLICATION) }.ok()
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
