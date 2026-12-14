//! Add or remove a folder in the `PATH` Windows gives new processes.
//!
//! The value lives in the registry (`HKLM\...\Session Manager\Environment`
//! for every user, `HKCU\Environment` for one). It is edited in place, keeping
//! its type (`REG_EXPAND_SZ`, so `%SystemRoot%` entries keep working) and every
//! other entry exactly as it was; `setx` would truncate it at 1024 characters.

fn same_entry(entry: &str, dir: &str) -> bool {
    let clean = |text: &str| text.trim().trim_end_matches('\\').to_lowercase();
    clean(entry) == clean(dir)
}

/// `current` with `dir` appended, or `None` when it is already there.
pub fn with(current: &str, dir: &str) -> Option<String> {
    if current.split(';').any(|entry| same_entry(entry, dir)) {
        return None;
    }
    // A trailing `;` stays trailing, so `without` gives back exactly `current`.
    Some(match current {
        "" => dir.to_owned(),
        _ if current.ends_with(';') => format!("{current}{dir};"),
        _ => format!("{current};{dir}"),
    })
}

/// The entry with an unbalanced `"`: `cmd.exe` then ignores every entry after
/// it (PowerShell and `where` do not), so programs installed later vanish there.
pub fn stray_quote(current: &str) -> Option<&str> {
    current
        .split(';')
        .find(|entry| entry.matches('"').count() % 2 == 1)
}

/// `current` without `dir`, or `None` when it is not there.
pub fn without(current: &str, dir: &str) -> Option<String> {
    let kept: Vec<&str> = current
        .split(';')
        .filter(|entry| !same_entry(entry, dir))
        .collect();
    (kept.len() != current.split(';').count()).then(|| kept.join(";"))
}

#[cfg(windows)]
pub use registry::{add, remove, value};

#[cfg(windows)]
mod registry {
    use ::windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, LPARAM, WPARAM};
    use ::windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ,
        REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW,
        RegQueryValueExW, RegSetValueExW,
    };
    use ::windows::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };
    use ::windows::core::{PCWSTR, w};

    use crate::error::{Error, Result};

    const SYSTEM_KEY: PCWSTR = w!(r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment");
    const USER_KEY: PCWSTR = w!("Environment");

    fn failed(error: ::windows::core::Error) -> Error {
        Error::Hotspot(format!("Cannot update PATH: {}", error.message()))
    }

    struct Key(HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: opened by RegCreateKeyExW below.
            let _ = unsafe { RegCloseKey(self.0) };
        }
    }

    fn open(system: bool) -> Result<Key> {
        if system {
            open_key(HKEY_LOCAL_MACHINE, SYSTEM_KEY)
        } else {
            open_key(HKEY_CURRENT_USER, USER_KEY)
        }
    }

    fn open_key(root: HKEY, subkey: PCWSTR) -> Result<Key> {
        let mut key = HKEY::default();
        // SAFETY: valid key/out pointer; creates HKCU\Environment if a profile lacks it.
        unsafe {
            RegCreateKeyExW(
                root,
                subkey,
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
                None,
                &mut key,
                None,
            )
        }
        .ok()
        .map_err(failed)?;
        Ok(Key(key))
    }

    /// The current `Path` and its type (`REG_EXPAND_SZ` when it does not exist yet).
    fn read(key: &Key) -> Result<(String, REG_VALUE_TYPE)> {
        let mut kind = REG_VALUE_TYPE::default();
        let mut size = 0u32;
        // SAFETY: size query with valid out pointers.
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                w!("Path"),
                None,
                Some(&mut kind),
                None,
                Some(&mut size),
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok((String::new(), REG_EXPAND_SZ));
        }
        status.ok().map_err(failed)?;
        let mut buffer = vec![0u16; (size as usize).div_ceil(2) + 1];
        let mut size = (buffer.len() * 2) as u32;
        // SAFETY: `buffer` holds `size` bytes.
        unsafe {
            RegQueryValueExW(
                key.0,
                w!("Path"),
                None,
                Some(&mut kind),
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut size),
            )
        }
        .ok()
        .map_err(failed)?;
        if kind != REG_SZ && kind != REG_EXPAND_SZ {
            return Err(Error::Hotspot(
                "Cannot update PATH: it is not a string in the registry.".to_owned(),
            ));
        }
        let length = buffer
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(buffer.len());
        Ok((String::from_utf16_lossy(&buffer[..length]), kind))
    }

    fn write(key: &Key, value: &str, kind: REG_VALUE_TYPE) -> Result<()> {
        let data: Vec<u8> = value
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        // SAFETY: `data` is a NUL-terminated UTF-16 string.
        unsafe { RegSetValueExW(key.0, w!("Path"), None, kind, Some(&data)) }
            .ok()
            .map_err(failed)?;
        // Tell Explorer (and the terminals it starts) that the environment changed.
        // SAFETY: broadcast with a static string; a hung window is skipped after 5 s.
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                WPARAM(0),
                LPARAM(w!("Environment").as_ptr() as isize),
                SMTO_ABORTIFHUNG,
                5000,
                None,
            );
        }
        Ok(())
    }

    fn edit(system: bool, change: impl Fn(&str) -> Option<String>) -> Result<bool> {
        edit_key(&open(system)?, change)
    }

    fn edit_key(key: &Key, change: impl Fn(&str) -> Option<String>) -> Result<bool> {
        let (current, kind) = read(key)?;
        match change(&current) {
            Some(updated) => write(key, &updated, kind).map(|()| true),
            None => Ok(false),
        }
    }

    /// The current `PATH` (system or user) as stored, variables unexpanded.
    pub fn value(system: bool) -> Result<String> {
        read(&open(system)?).map(|(value, _)| value)
    }

    /// Append `dir`; `false` when it was already there.
    pub fn add(system: bool, dir: &str) -> Result<bool> {
        edit(system, |current| super::with(current, dir))
    }

    /// Remove `dir`; `false` when it was not there.
    pub fn remove(system: bool, dir: &str) -> Result<bool> {
        edit(system, |current| super::without(current, dir))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use ::windows::Win32::System::Registry::RegDeleteTreeW;

        /// Against a scratch key in HKCU, never the real PATH.
        #[test]
        fn the_value_type_survives_add_and_remove() {
            const SCRATCH: PCWSTR = w!(r"Software\hotspot-share-path-test");
            for kind in [REG_EXPAND_SZ, REG_SZ] {
                let key = open_key(HKEY_CURRENT_USER, SCRATCH).unwrap();
                let original = r"%SystemRoot%\system32;C:\Tools";
                write(&key, original, kind).unwrap();
                assert!(edit_key(&key, |current| super::super::with(current, r"C:\hs")).unwrap());
                let (added, added_kind) = read(&key).unwrap();
                assert_eq!(
                    (added.as_str(), added_kind),
                    (r"%SystemRoot%\system32;C:\Tools;C:\hs", kind)
                );
                assert!(
                    edit_key(&key, |current| super::super::without(current, r"C:\hs")).unwrap()
                );
                assert_eq!(read(&key).unwrap(), (original.to_owned(), kind));
                drop(key);
                // SAFETY: deletes only the scratch key created above.
                unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, SCRATCH) }
                    .ok()
                    .unwrap();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIR: &str = r"C:\Program Files\hotspot-share";

    #[test]
    fn appends_once() {
        let current = r"%SystemRoot%\system32;C:\Tools";
        assert_eq!(
            with(current, DIR).unwrap(),
            format!(r"%SystemRoot%\system32;C:\Tools;{DIR}")
        );
        assert_eq!(
            with(&format!(r"{current};c:\program files\HOTSPOT-SHARE\"), DIR),
            None
        );
        assert_eq!(with("", DIR).unwrap(), DIR);
        assert_eq!(
            with(r"C:\Tools;", DIR).unwrap(),
            format!(r"C:\Tools;{DIR};")
        );
    }

    #[test]
    fn removing_gives_back_exactly_what_was_there() {
        for current in [
            "",
            r"C:\Tools",
            r"C:\Tools;",
            r"%SystemRoot%\system32;;C:\Tools;",
        ] {
            assert_eq!(
                without(&with(current, DIR).unwrap(), DIR).unwrap(),
                current,
                "{current:?}"
            );
        }
    }

    #[test]
    fn removes_every_copy_and_keeps_the_rest_untouched() {
        let current = format!(r"%SystemRoot%\system32;{DIR};C:\Tools;;{DIR}\");
        assert_eq!(
            without(&current, DIR).unwrap(),
            r"%SystemRoot%\system32;C:\Tools;"
        );
        assert_eq!(without(r"C:\Tools", DIR), None);
    }

    #[test]
    fn unbalanced_quotes_are_found() {
        let broken = r#"C:\Go\bin;C:\Program Files\WireGuard";C:\Docker"#;
        assert_eq!(stray_quote(broken), Some(r#"C:\Program Files\WireGuard""#));
        assert_eq!(
            stray_quote(r#"C:\Tools;"C:\Program Files\App";C:\Go"#),
            None
        );
    }

    #[test]
    fn a_prefix_is_not_the_same_folder() {
        assert_eq!(without(r"C:\Program Files\hotspot-share-old", DIR), None);
    }
}
