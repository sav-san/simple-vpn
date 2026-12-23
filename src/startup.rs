//! Per-user launch of the notification tray. The Windows service independently
//! owns the network connection and can start before a desktop session exists.
use std::{
    io,
    os::windows::ffi::OsStrExt,
    ptr::{null, null_mut},
    sync::Mutex,
};
use windows_sys::{
    w,
    Win32::{
        Foundation::{
            ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, ERROR_UNSUPPORTED_TYPE,
        },
        System::Registry::*,
    },
};

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

fn check(code: u32) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

/// Apply only real transitions, including the first state after an upgrade.
/// Keep the user's choice if they change Windows startup settings mid-session.
pub fn sync(enabled: bool) -> io::Result<()> {
    static LAST: Mutex<Option<bool>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap();
    if last.replace(enabled) == Some(enabled) {
        return Ok(());
    }

    set(enabled, false)
}

// If Windows shuts down without letting the watcher restore the LAN
// settings, clean up on the next login even with automation disabled.
pub fn recovery(enabled: bool) -> io::Result<()> {
    set(enabled, true)
}

fn set(enabled: bool, once: bool) -> io::Result<()> {
    let mut command = vec![b'"' as u16];
    command.extend(std::env::current_exe()?.as_os_str().encode_wide());
    command.extend(
        if once {
            "\" --proxy-watch\0"
        } else {
            "\" --tray\0"
        }
        .encode_utf16(),
    );
    let bytes = (command.len() * 2) as u32;

    let path = if once {
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce")
    } else {
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run")
    };
    let value = if once {
        w!("SimpleVPNProxyRecovery")
    } else {
        w!("SimpleVPN")
    };
    let access = KEY_QUERY_VALUE | KEY_SET_VALUE;
    let mut handle = null_mut();
    unsafe {
        if enabled {
            check(RegCreateKeyExW(
                HKEY_CURRENT_USER,
                path,
                0,
                null(),
                REG_OPTION_NON_VOLATILE,
                access,
                null(),
                &mut handle,
                null_mut(),
            ))?;
        } else {
            let code = RegOpenKeyExW(HKEY_CURRENT_USER, path, 0, access, &mut handle);
            if code == ERROR_FILE_NOT_FOUND {
                return Ok(());
            }
            check(code)?;
        }
        let key = Key(handle);
        let mut current = vec![0u16; command.len()];
        let mut size = bytes;
        let code = RegGetValueW(
            key.0,
            null(),
            value,
            RRF_RT_REG_SZ,
            null_mut(),
            current.as_mut_ptr().cast(),
            &mut size,
        );
        match code {
            ERROR_FILE_NOT_FOUND if enabled => check(RegSetValueExW(
                key.0,
                value,
                0,
                REG_SZ,
                command.as_ptr().cast(),
                bytes,
            )),
            ERROR_FILE_NOT_FOUND => Ok(()),
            ERROR_SUCCESS if size == bytes && current == command => {
                if enabled {
                    Ok(())
                } else {
                    check(RegDeleteValueW(key.0, value))
                }
            }
            // Never replace another install or another program's startup command.
            ERROR_SUCCESS | ERROR_MORE_DATA | ERROR_UNSUPPORTED_TYPE if !enabled => Ok(()),
            ERROR_SUCCESS => Err(io::ErrorKind::AlreadyExists.into()),
            other => check(other),
        }
    }
}
