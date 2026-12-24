//! Per-user Windows autostart management (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).
//!
//! No administrator permission is required because it writes strictly to the current user's Run key.

#[cfg(target_os = "windows")]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(target_os = "windows")]
const VALUE_NAME: &str = "allgetgpui";

/// Return whether Parcel is currently registered to start automatically with Windows.
#[cfg(target_os = "windows")]
#[must_use]
pub fn is_autostart_enabled() -> bool {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };

    let subkey: Vec<u16> = OsStr::new(RUN_KEY)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let name: Vec<u16> = OsStr::new(VALUE_NAME)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: Valid null-terminated UTF-16 strings; handle is always closed when opened.
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return false;
        }
        let mut data_len = 0u32;
        let status = RegQueryValueExW(
            hkey,
            name.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut data_len,
        );
        RegCloseKey(hkey);
        status == 0 && data_len > 2
    }
}

#[cfg(not(target_os = "windows"))]
#[must_use]
pub fn is_autostart_enabled() -> bool {
    false
}

/// Enable or disable Windows login autostart (starts quietly minimized to the system tray).
#[cfg(target_os = "windows")]
pub fn set_autostart_enabled(enabled: bool) -> std::io::Result<()> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
        RegOpenKeyExW, RegSetValueExW,
    };

    let subkey: Vec<u16> = OsStr::new(RUN_KEY)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let name: Vec<u16> = OsStr::new(VALUE_NAME)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let exe_cmd = if enabled {
        let exe = std::env::current_exe()?;
        Some(format!("\"{}\" --minimized", exe.to_string_lossy()))
    } else {
        None
    };

    // SAFETY: Null-terminated UTF-16 key/value names and byte length calculated from UTF-16 slice.
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let open_rc = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        );
        if open_rc != 0 {
            return Err(std::io::Error::from_raw_os_error(open_rc as i32));
        }

        let rc = if let Some(cmd) = exe_cmd {
            let wide: Vec<u16> = OsStr::new(&cmd)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            RegSetValueExW(
                hkey,
                name.as_ptr(),
                0,
                REG_SZ,
                wide.as_ptr().cast(),
                (wide.len() * std::mem::size_of::<u16>()) as u32,
            )
        } else {
            let del_rc = RegDeleteValueW(hkey, name.as_ptr());
            // ERROR_FILE_NOT_FOUND (2) means already absent — treat as success.
            if del_rc == 2 { 0 } else { del_rc }
        };

        RegCloseKey(hkey);
        if rc != 0 {
            return Err(std::io::Error::from_raw_os_error(rc as i32));
        }
    }

    crate::logger::info(&format!("Autostart set to {enabled}"));
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn set_autostart_enabled(_enabled: bool) -> std::io::Result<()> {
    Ok(())
}
