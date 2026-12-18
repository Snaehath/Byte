//! Native Win32 calls for small housekeeping tasks: desktop wallpaper,
//! Recycle Bin and light/dark theme. Direct API calls, no PowerShell.

use std::path::{Path, PathBuf};

#[cfg(windows)]
mod ffi {
    use std::ffi::c_void;

    /// SHQUERYRBINFO. shellapi.h packs it to 1 byte only on 32-bit Windows.
    #[cfg_attr(target_pointer_width = "32", repr(C, packed(1)))]
    #[cfg_attr(not(target_pointer_width = "32"), repr(C))]
    #[derive(Default)]
    pub struct QueryRbInfo {
        pub cb_size: u32,
        pub size: i64,
        pub num_items: i64,
    }

    #[link(name = "user32")]
    extern "system" {
        pub fn SystemParametersInfoW(action: u32, uiparam: u32, pvparam: *mut c_void, winini: u32) -> i32;
        pub fn SendMessageTimeoutW(
            hwnd: *mut c_void,
            msg: u32,
            wparam: usize,
            lparam: isize,
            flags: u32,
            timeout: u32,
            result: *mut usize,
        ) -> isize;
    }

    #[link(name = "shell32")]
    extern "system" {
        pub fn SHQueryRecycleBinW(root: *const u16, info: *mut QueryRbInfo) -> i32;
        pub fn SHEmptyRecycleBinW(hwnd: *mut c_void, root: *const u16, flags: u32) -> i32;
    }

    #[link(name = "advapi32")]
    extern "system" {
        pub fn RegGetValueW(
            hkey: isize,
            subkey: *const u16,
            value: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut c_void,
            size: *mut u32,
        ) -> i32;
        pub fn RegSetKeyValueW(
            hkey: isize,
            subkey: *const u16,
            value: *const u16,
            kind: u32,
            data: *const c_void,
            size: u32,
        ) -> i32;
    }

    pub const SPI_SETDESKWALLPAPER: u32 = 0x0014;
    pub const SPI_GETDESKWALLPAPER: u32 = 0x0073;
    pub const SPIF_UPDATEINIFILE: u32 = 0x01;
    pub const SPIF_SENDCHANGE: u32 = 0x02;

    pub const SHERB_NOCONFIRMATION: u32 = 0x1;
    pub const SHERB_NOPROGRESSUI: u32 = 0x2;
    pub const SHERB_NOSOUND: u32 = 0x4;

    pub const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
    pub const RRF_RT_REG_DWORD: u32 = 0x10;
    pub const REG_DWORD: u32 = 4;
    pub const HWND_BROADCAST: *mut c_void = 0xffff as *mut c_void;
    pub const WM_SETTINGCHANGE: u32 = 0x001A;
    pub const SMTO_ABORTIFHUNG: u32 = 0x2;

    pub fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
}

/// Image types Windows can use as a wallpaper.
pub const WALLPAPER_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "bmp"];

pub fn is_wallpaper_image(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| WALLPAPER_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Set the desktop wallpaper for all monitors and persist it.
pub fn set_wallpaper(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    unsafe {
        let mut wide = ffi::wide(&path.to_string_lossy());
        let ok = ffi::SystemParametersInfoW(
            ffi::SPI_SETDESKWALLPAPER,
            0,
            wide.as_mut_ptr().cast(),
            ffi::SPIF_UPDATEINIFILE | ffi::SPIF_SENDCHANGE,
        );
        if ok != 0 { Ok(()) } else { Err("Windows wouldn't change the wallpaper.".to_string()) }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err("Changing the wallpaper is only supported on Windows.".to_string())
    }
}

/// Path of the current wallpaper image, if any.
pub fn current_wallpaper() -> Option<PathBuf> {
    #[cfg(windows)]
    unsafe {
        let mut buf = [0u16; 1024];
        let ok = ffi::SystemParametersInfoW(ffi::SPI_GETDESKWALLPAPER, buf.len() as u32, buf.as_mut_ptr().cast(), 0);
        if ok == 0 {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let path = String::from_utf16_lossy(&buf[..len]);
        (!path.is_empty()).then(|| PathBuf::from(path))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Number of items and total bytes in the Recycle Bin (all drives).
pub fn recycle_bin_info() -> Result<(u64, u64), String> {
    #[cfg(windows)]
    unsafe {
        let mut info = ffi::QueryRbInfo {
            cb_size: std::mem::size_of::<ffi::QueryRbInfo>() as u32,
            ..Default::default()
        };
        let hr = ffi::SHQueryRecycleBinW(std::ptr::null(), &mut info);
        if hr < 0 {
            return Err(format!("Couldn't read the Recycle Bin (0x{:08X}).", hr as u32));
        }
        let (items, size) = (info.num_items, info.size);
        Ok((items.max(0) as u64, size.max(0) as u64))
    }
    #[cfg(not(windows))]
    {
        Err("The Recycle Bin is only available on Windows.".to_string())
    }
}

/// Permanently empty the Recycle Bin on all drives, without Windows' own
/// confirmation dialog (Byte asks first).
pub fn empty_recycle_bin() -> Result<(), String> {
    #[cfg(windows)]
    unsafe {
        let hr = ffi::SHEmptyRecycleBinW(
            std::ptr::null_mut(),
            std::ptr::null(),
            ffi::SHERB_NOCONFIRMATION | ffi::SHERB_NOPROGRESSUI | ffi::SHERB_NOSOUND,
        );
        if hr >= 0 { Ok(()) } else { Err(format!("Windows couldn't empty the Recycle Bin (0x{:08X}).", hr as u32)) }
    }
    #[cfg(not(windows))]
    {
        Err("The Recycle Bin is only available on Windows.".to_string())
    }
}

#[cfg(windows)]
const PERSONALIZE_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

/// True when apps use dark mode.
pub fn is_dark_mode() -> Option<bool> {
    #[cfg(windows)]
    unsafe {
        let key = ffi::wide(PERSONALIZE_KEY);
        let value = ffi::wide("AppsUseLightTheme");
        let mut data: u32 = 1;
        let mut size = std::mem::size_of::<u32>() as u32;
        let rc = ffi::RegGetValueW(
            ffi::HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            ffi::RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut data as *mut u32).cast(),
            &mut size,
        );
        (rc == 0).then_some(data == 0)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Switch Windows and apps to dark or light mode.
pub fn set_dark_mode(dark: bool) -> Result<(), String> {
    #[cfg(windows)]
    unsafe {
        let key = ffi::wide(PERSONALIZE_KEY);
        let light: u32 = if dark { 0 } else { 1 };
        for name in ["AppsUseLightTheme", "SystemUsesLightTheme"] {
            let value = ffi::wide(name);
            let rc = ffi::RegSetKeyValueW(
                ffi::HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                ffi::REG_DWORD,
                (&light as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
            if rc != 0 {
                return Err(format!("Windows wouldn't change the theme (error {rc})."));
            }
        }
        // Tell the taskbar, Explorer and open apps to repaint with the new theme.
        let topic = ffi::wide("ImmersiveColorSet");
        let mut result = 0usize;
        ffi::SendMessageTimeoutW(
            ffi::HWND_BROADCAST,
            ffi::WM_SETTINGCHANGE,
            0,
            topic.as_ptr() as isize,
            ffi::SMTO_ABORTIFHUNG,
            1000,
            &mut result,
        );
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = dark;
        Err("Changing the theme is only supported on Windows.".to_string())
    }
}

/// "1.2 GB", "340 MB", "12 KB".
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["bytes", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    match unit {
        0 => format!("{bytes} bytes"),
        3 if value < 10.0 => format!("{value:.1} {}", UNITS[unit]),
        _ => format!("{:.0} {}", value, UNITS[unit]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_sizes() {
        assert_eq!(format_bytes(512), "512 bytes");
        assert_eq!(format_bytes(12 * 1024), "12 KB");
        assert_eq!(format_bytes(340 * 1024 * 1024), "340 MB");
        assert_eq!(format_bytes(1_288_490_189), "1.2 GB");
    }

    #[test]
    fn wallpaper_extensions() {
        assert!(is_wallpaper_image(Path::new("a/B.JPG")));
        assert!(is_wallpaper_image(Path::new("x.png")));
        assert!(!is_wallpaper_image(Path::new("x.gif")));
        assert!(!is_wallpaper_image(Path::new("noext")));
    }

    #[cfg(windows)]
    #[test]
    fn rb_info_layout() {
        // Must match the Windows SDK's sizeof(SHQUERYRBINFO) on x64.
        #[cfg(target_pointer_width = "64")]
        assert_eq!(std::mem::size_of::<ffi::QueryRbInfo>(), 24);
    }
}
