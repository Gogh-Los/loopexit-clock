use std::io;
use std::os::windows::ffi::OsStrExt;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows_sys::Win32::System::Registry::*;
use windows_sys::w;

use crate::reminder::{DEFAULT_FOCUS, DEFAULT_REST, MAX_SECONDS};

const KEY: *const u16 = w!(r"Software\LoopExit");
const PREFS: *const u16 = w!("Preferences");
const RUN: *const u16 = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const RUN_VALUE: *const u16 = w!("LoopExit");
#[derive(Clone, Copy)]
pub struct Settings {
    pub focus: u32,
    pub rest: u32,
    pub seconds: bool,
    pub sound: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            focus: DEFAULT_FOCUS,
            rest: DEFAULT_REST,
            seconds: true,
            sound: true,
        }
    }
}

impl Settings {
    pub fn load() -> Self {
        let mut data = [0u32; 3];
        let mut size = size_of_val(&data) as u32;
        let result = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                KEY,
                PREFS,
                RRF_RT_REG_BINARY,
                null_mut(),
                data.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if result == 0
            && size == size_of_val(&data) as u32
            && (1..=MAX_SECONDS).contains(&data[0])
            && (1..=MAX_SECONDS).contains(&data[1])
        {
            Self {
                focus: whole_minutes(data[0]),
                rest: whole_minutes(data[1]),
                seconds: data[2] & 1 != 0,
                sound: data[2] & 2 != 0,
            }
        } else {
            Self::default()
        }
    }

    fn store(self) -> io::Result<()> {
        let data = [
            self.focus,
            self.rest,
            u32::from(self.seconds) | (u32::from(self.sound) << 1),
        ];
        let mut key = null_mut();
        check(unsafe { RegCreateKeyW(HKEY_CURRENT_USER, KEY, &mut key) })?;
        let result = unsafe {
            let result = RegSetValueExW(
                key,
                PREFS,
                0,
                REG_BINARY,
                data.as_ptr().cast(),
                size_of_val(&data) as u32,
            );
            RegCloseKey(key);
            result
        };
        check(result)
    }
}

fn whole_minutes(seconds: u32) -> u32 {
    ((seconds + 30) / 60).clamp(1, MAX_SECONDS / 60) * 60
}

fn check(status: u32) -> io::Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

pub fn autostart() -> io::Result<bool> {
    let mut size = 0;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN,
            RUN_VALUE,
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            &mut size,
        )
    };
    match result {
        0 => Ok(true),
        ERROR_FILE_NOT_FOUND => Ok(false),
        code => check(code).map(|()| false),
    }
}

fn set_autostart(enabled: bool) -> io::Result<()> {
    if !enabled {
        let result = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, RUN_VALUE) };
        return if result == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            check(result)
        };
    }

    let executable = std::env::current_exe()?;
    let quote = u16::from(b'"');
    let command: Vec<u16> = [quote]
        .into_iter()
        .chain(executable.as_os_str().encode_wide())
        .chain([quote, 0])
        .collect();
    if command.len() > 261 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "程序路径超出 Windows 自启动命令长度限制。",
        ));
    }
    check(unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            RUN,
            RUN_VALUE,
            REG_SZ,
            command.as_ptr().cast(),
            (command.len() * 2) as u32,
        )
    })
}

pub fn save(settings: Settings, startup: bool, original_startup: bool) -> io::Result<()> {
    let previous = Settings::load();
    settings.store()?;
    if startup != original_startup
        && let Err(error) = set_autostart(startup)
    {
        previous.store()?;
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_durations_are_rounded_to_whole_minutes() {
        assert_eq!(whole_minutes(1), 60);
        assert_eq!(whole_minutes(89), 60);
        assert_eq!(whole_minutes(90), 120);
        assert_eq!(whole_minutes(10_799), MAX_SECONDS);
    }
}
