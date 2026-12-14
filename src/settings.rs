use std::io;
#[cfg(not(debug_assertions))]
use std::os::windows::ffi::OsStrExt;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows_sys::Win32::System::Registry::*;
use windows_sys::w;

use crate::reminder::{DEFAULT_EXTEND, DEFAULT_FOCUS, DEFAULT_REST, MAX_SECONDS};

const KEY: *const u16 = w!(r"Software\LoopExit");
const PREFS: *const u16 = w!("Preferences");
const RUN: *const u16 = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const RUN_VALUE: *const u16 = w!("LoopExit");

#[cfg(debug_assertions)]
static DEBUG_PREFS: std::sync::Mutex<Option<[u8; 16]>> = std::sync::Mutex::new(None);
#[cfg(debug_assertions)]
static DEBUG_AUTOSTART: std::sync::Mutex<Option<bool>> = std::sync::Mutex::new(None);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotifyStyle {
    Popup,
    Fullscreen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub focus: u32,
    pub rest: u32,
    pub extend: u32,
    pub seconds: bool,
    pub sound: bool,
    pub notify_style: NotifyStyle,
    pub supervise: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            focus: DEFAULT_FOCUS,
            rest: DEFAULT_REST,
            extend: DEFAULT_EXTEND,
            seconds: true,
            sound: true,
            notify_style: NotifyStyle::Popup,
            supervise: false,
        }
    }
}

impl Settings {
    pub fn load() -> Self {
        #[cfg(debug_assertions)]
        if let Some(buf) = *DEBUG_PREFS.lock().unwrap_or_else(|e| e.into_inner()) {
            return Self::decode(&buf).unwrap_or_default();
        }
        Self::load_from_registry()
    }

    fn load_from_registry() -> Self {
        let mut buf = [0u8; 16];
        let mut size = buf.len() as u32;
        let result = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                KEY,
                PREFS,
                RRF_RT_REG_BINARY,
                null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if result == 0 {
            Self::decode(&buf[..(size as usize).min(buf.len())]).unwrap_or_default()
        } else {
            Self::default()
        }
    }

    fn encode(self) -> [u32; 4] {
        [
            self.focus,
            self.rest,
            u32::from(self.seconds)
                | (u32::from(self.sound) << 1)
                | (u32::from(self.notify_style == NotifyStyle::Fullscreen) << 2)
                | (u32::from(self.supervise) << 3),
            self.extend,
        ]
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != 12 && bytes.len() != 16 {
            return None;
        }
        let word = |idx: usize| -> u32 {
            let start = idx * 4;
            u32::from_le_bytes(bytes[start..start + 4].try_into().unwrap())
        };
        let focus = word(0);
        let rest = word(1);
        let flags = word(2);
        if !(1..=MAX_SECONDS).contains(&focus) || !(1..=MAX_SECONDS).contains(&rest) {
            return None;
        }
        let (extend, notify_style, supervise) = if bytes.len() == 16 {
            let extend = word(3);
            if !(1..=MAX_SECONDS).contains(&extend) {
                return None;
            }
            let style = if flags & 4 != 0 {
                NotifyStyle::Fullscreen
            } else {
                NotifyStyle::Popup
            };
            (whole_minutes(extend), style, flags & 8 != 0)
        } else {
            (DEFAULT_EXTEND, NotifyStyle::Popup, false)
        };
        Some(Self {
            focus: whole_minutes(focus),
            rest: whole_minutes(rest),
            extend,
            seconds: flags & 1 != 0,
            sound: flags & 2 != 0,
            notify_style,
            supervise,
        })
    }

    fn store(self) -> io::Result<()> {
        #[cfg(debug_assertions)]
        {
            let data = self.encode();
            let mut bytes = [0u8; 16];
            for (chunk, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(data) {
                chunk.copy_from_slice(&word.to_le_bytes());
            }
            *DEBUG_PREFS.lock().unwrap_or_else(|e| e.into_inner()) = Some(bytes);
            Ok(())
        }
        #[cfg(not(debug_assertions))]
        {
            let data = self.encode();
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
    #[cfg(debug_assertions)]
    if let Some(enabled) = *DEBUG_AUTOSTART.lock().unwrap_or_else(|e| e.into_inner()) {
        return Ok(enabled);
    }
    autostart_from_registry()
}

fn autostart_from_registry() -> io::Result<bool> {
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
    #[cfg(debug_assertions)]
    {
        *DEBUG_AUTOSTART.lock().unwrap_or_else(|e| e.into_inner()) = Some(enabled);
        Ok(())
    }
    #[cfg(not(debug_assertions))]
    {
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

    #[test]
    fn settings_encode_decode_roundtrip_and_legacy_12_bytes() {
        for style in [NotifyStyle::Popup, NotifyStyle::Fullscreen] {
            for supervise in [false, true] {
                let settings = Settings {
                    focus: 35 * 60,
                    rest: 8 * 60,
                    extend: 12 * 60,
                    seconds: false,
                    sound: true,
                    notify_style: style,
                    supervise,
                };
                let words = settings.encode();
                let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
                assert_eq!(Settings::decode(&bytes), Some(settings));
            }
        }

        let legacy: Vec<u8> = [25 * 60u32, 3 * 60u32, 1u32]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        assert_eq!(
            Settings::decode(&legacy),
            Some(Settings {
                focus: 25 * 60,
                rest: 3 * 60,
                extend: DEFAULT_EXTEND,
                seconds: true,
                sound: false,
                notify_style: NotifyStyle::Popup,
                supervise: false,
            })
        );
        assert_eq!(Settings::decode(&[0u8; 8]), None);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn debug_settings_save_is_isolated_in_memory() {
        struct ResetGuard;
        impl Drop for ResetGuard {
            fn drop(&mut self) {
                *DEBUG_PREFS.lock().unwrap_or_else(|e| e.into_inner()) = None;
                *DEBUG_AUTOSTART.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
        }
        let _guard = ResetGuard;

        let initial_autostart = autostart().unwrap();
        let custom = Settings {
            focus: 25 * 60,
            rest: 7 * 60,
            extend: 10 * 60,
            seconds: false,
            sound: false,
            notify_style: NotifyStyle::Fullscreen,
            supervise: true,
        };
        save(custom, !initial_autostart, initial_autostart).unwrap();

        assert_eq!(Settings::load(), custom);
        assert_eq!(autostart().unwrap(), !initial_autostart);
    }
}
