//! Configuration loading and validation.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

pub const MIN_PASSWORD_LENGTH: usize = 8;
pub const MAX_PASSWORD_LENGTH: usize = 63;
pub const MAX_SSID_BYTES: usize = 32;

/// User-configurable hotspot values.
///
/// `interface` is the transmitter (Wi-Fi adapter broadcasting the hotspot) and
/// `source` the receiver (upstream connection being shared). Both default to
/// the operating system's choice. Credentials are only required by `start`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HotspotSettings {
    pub ssid: Option<String>,
    pub password: Option<String>,
    pub interface: Option<String>,
    pub source: Option<String>,
}

/// Command-line values that win over the environment when set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overrides {
    pub interface: Option<String>,
    pub source: Option<String>,
}

/// Load simple `KEY=value` entries from `path` without replacing existing variables.
///
/// A missing file is ignored; any other read error is returned.
pub fn load_env(path: &Path, environment: &mut HashMap<String, String>) -> io::Result<()> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = unquote(value.trim());
        environment
            .entry(key.trim().to_owned())
            .or_insert_with(|| value.to_owned());
    }
    Ok(())
}

/// One pair of matching quotes around a value is not part of it.
fn unquote(value: &str) -> &str {
    let bytes = value.as_bytes();
    match bytes {
        [first @ (b'"' | b'\''), .., last] if first == last => &value[1..value.len() - 1],
        _ => value,
    }
}

/// `KEY="value"` lines that [`load_env`] reads back unchanged.
pub fn format_env(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{key}=\"{value}\"\n"))
        .collect()
}

/// Write `contents` to `path`, readable only by its owner where the OS allows.
pub fn write_private(path: &Path, contents: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(contents.as_bytes())
    }
    #[cfg(not(unix))]
    fs::write(path, contents)
}

/// The `.env` next to the executable: a portable copy keeps its settings there.
pub fn portable_env_file() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join(".env"))
}

/// Per-user settings: `%APPDATA%\hotspot-share\.env`, `~/.config/hotspot-share/.env`.
///
/// Under `sudo` this is the invoking user's file, not root's.
pub fn user_env_file() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = match crate::platforms::sudo_user_home() {
        Some(home) => Some(home.join(".config")),
        None => std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config"))),
    };
    Some(base?.join("hotspot-share").join(".env"))
}

/// The settings file in use: the repository's `.env` in debug builds; else the
/// one next to the executable, then the per-user one.
pub fn env_file() -> Option<PathBuf> {
    if cfg!(debug_assertions) {
        return Some(Path::new(env!("CARGO_MANIFEST_DIR")).join(".env"));
    }
    [portable_env_file(), user_env_file()]
        .into_iter()
        .flatten()
        .find(|path| path.is_file())
}

/// Read settings from `environment` (plus `env_file`), apply non-empty overrides and validate when required.
pub fn load_settings(
    require_credentials: bool,
    mut environment: HashMap<String, String>,
    env_file: Option<&Path>,
    overrides: Overrides,
) -> Result<HotspotSettings> {
    if let Some(path) = env_file {
        load_env(path, &mut environment)
            .map_err(|error| Error::Config(format!("cannot read {}: {error}", path.display())))?;
    }
    let read = |name: &str| {
        environment
            .get(name)
            .filter(|value| !value.is_empty())
            .cloned()
    };
    let non_empty = |value: Option<String>| value.filter(|value| !value.is_empty());

    let settings = HotspotSettings {
        ssid: read("HOTSPOT_SSID"),
        password: read("HOTSPOT_PASSWORD"),
        interface: non_empty(overrides.interface).or_else(|| read("HOTSPOT_INTERFACE")),
        source: non_empty(overrides.source).or_else(|| read("HOTSPOT_SOURCE")),
    };
    if require_credentials {
        validate_credentials(&settings)?;
    }
    Ok(settings)
}

/// Validate values shared by the Windows and NetworkManager backends.
pub fn validate_credentials(settings: &HotspotSettings) -> Result<()> {
    let (Some(ssid), Some(password)) = (settings.ssid.as_deref(), settings.password.as_deref())
    else {
        return Err(Error::Config(
            "Set HOTSPOT_SSID and HOTSPOT_PASSWORD: run hotspot-share install, or create a .env (copy .env.example)."
                .to_owned(),
        ));
    };
    if ssid.len() > MAX_SSID_BYTES {
        return Err(Error::Config(format!(
            "HOTSPOT_SSID must be at most {MAX_SSID_BYTES} UTF-8 bytes long."
        )));
    }
    if !(MIN_PASSWORD_LENGTH..=MAX_PASSWORD_LENGTH).contains(&password.chars().count()) {
        return Err(Error::Config(format!(
            "HOTSPOT_PASSWORD must be between {MIN_PASSWORD_LENGTH} and {MAX_PASSWORD_LENGTH} characters long."
        )));
    }
    if !password.is_ascii() {
        return Err(Error::Config(
            "HOTSPOT_PASSWORD must contain only ASCII characters (WPA2-PSK).".to_owned(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn valid_with(key: &str, value: &str) -> HashMap<String, String> {
        let mut values = env(&[("HOTSPOT_SSID", "Demo"), ("HOTSPOT_PASSWORD", "password")]);
        values.insert(key.to_owned(), value.to_owned());
        values
    }

    fn load(require: bool, values: HashMap<String, String>) -> Result<HotspotSettings> {
        load_settings(require, values, None, Overrides::default())
    }

    /// A fresh file under the system temp dir, removed on drop.
    struct TempFile(PathBuf);

    impl TempFile {
        fn new(contents: Option<&str>) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let name = format!(
                "hotspot-share-{}-{}.env",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            );
            let path = std::env::temp_dir().join(name);
            if let Some(contents) = contents {
                fs::write(&path, contents).unwrap();
            }
            TempFile(path)
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    #[test]
    fn list_can_run_without_credentials() {
        assert_eq!(
            load(false, HashMap::new()).unwrap(),
            HotspotSettings::default()
        );
    }

    #[test]
    fn start_requires_credentials() {
        assert!(matches!(load(true, HashMap::new()), Err(Error::Config(_))));
    }

    #[test]
    fn password_must_be_ascii_wpa_length() {
        for password in ["short", &"x".repeat(64), "senha-ção-123"] {
            let result = load(true, valid_with("HOTSPOT_PASSWORD", password));
            assert!(matches!(result, Err(Error::Config(_))), "{password}");
        }
        load(true, valid_with("HOTSPOT_PASSWORD", &"x".repeat(63))).unwrap();
    }

    #[test]
    fn password_length_counts_characters_not_bytes() {
        let message = load(true, valid_with("HOTSPOT_PASSWORD", "çççç"))
            .unwrap_err()
            .to_string();
        assert!(message.contains("between"), "{message}");
    }

    #[test]
    fn ssid_is_limited_to_32_utf8_bytes() {
        let message = load(true, valid_with("HOTSPOT_SSID", &"é".repeat(17)))
            .unwrap_err()
            .to_string();
        assert!(message.contains("32"), "{message}");
        load(true, valid_with("HOTSPOT_SSID", &"é".repeat(16))).unwrap();
    }

    #[test]
    fn reads_transmitter_and_source() {
        let settings = load(
            false,
            env(&[
                ("HOTSPOT_INTERFACE", "wlan1"),
                ("HOTSPOT_SOURCE", "iPhone USB"),
            ]),
        )
        .unwrap();
        assert_eq!(settings.interface.as_deref(), Some("wlan1"));
        assert_eq!(settings.source.as_deref(), Some("iPhone USB"));
    }

    #[test]
    fn overrides_win_over_environment_but_unset_does_not() {
        let overrides = Overrides {
            interface: Some("wlan2".into()),
            source: None,
        };
        let settings = load_settings(
            false,
            env(&[("HOTSPOT_INTERFACE", "wlan1"), ("HOTSPOT_SOURCE", "eth0")]),
            None,
            overrides,
        )
        .unwrap();
        assert_eq!(settings.interface.as_deref(), Some("wlan2"));
        assert_eq!(settings.source.as_deref(), Some("eth0"));
    }

    #[test]
    fn empty_override_does_not_win() {
        let overrides = Overrides {
            interface: Some(String::new()),
            source: None,
        };
        let settings = load_settings(
            false,
            env(&[("HOTSPOT_INTERFACE", "wlan1")]),
            None,
            overrides,
        )
        .unwrap();
        assert_eq!(settings.interface.as_deref(), Some("wlan1"));
    }

    #[test]
    fn blank_values_are_treated_as_unset() {
        assert_eq!(
            load(false, env(&[("HOTSPOT_INTERFACE", "")]))
                .unwrap()
                .interface,
            None
        );
    }

    #[test]
    fn env_file_does_not_override_existing_values() {
        let file = TempFile::new(Some(
            "# comment\nHOTSPOT_SSID=file-value\nHOTSPOT_INTERFACE='wlan1'\ninvalid line\n",
        ));
        let mut values = env(&[("HOTSPOT_SSID", "shell-value")]);
        load_env(&file.0, &mut values).unwrap();
        assert_eq!(
            values,
            env(&[
                ("HOTSPOT_SSID", "shell-value"),
                ("HOTSPOT_INTERFACE", "wlan1")
            ])
        );
    }

    #[test]
    fn env_file_handles_crlf_and_equals_in_values() {
        let file = TempFile::new(Some(
            "HOTSPOT_PASSWORD = \"a=b=c123\"\r\nHOTSPOT_SOURCE=Ethernet 3\r\n",
        ));
        let mut values = HashMap::new();
        load_env(&file.0, &mut values).unwrap();
        assert_eq!(
            values,
            env(&[
                ("HOTSPOT_PASSWORD", "a=b=c123"),
                ("HOTSPOT_SOURCE", "Ethernet 3")
            ])
        );
    }

    #[test]
    fn written_values_read_back_unchanged() {
        let tricky = [
            "plain-password",
            "with spaces inside",
            " leading and trailing ",
            "ends with quote\"",
            "'single'",
            "\"double\"",
            "hash # and = sign",
            "Café ☕",
        ];
        for value in tricky {
            let file = TempFile::new(Some(&format_env(&[("HOTSPOT_PASSWORD", value)])));
            let mut values = HashMap::new();
            load_env(&file.0, &mut values).unwrap();
            assert_eq!(values["HOTSPOT_PASSWORD"], value, "{value:?}");
        }
    }

    #[test]
    fn hand_written_quotes_still_work() {
        let file = TempFile::new(Some("A='x'\nB=\"y\"\nC=\"\nD=it's\n"));
        let mut values = HashMap::new();
        load_env(&file.0, &mut values).unwrap();
        assert_eq!(
            values,
            env(&[("A", "x"), ("B", "y"), ("C", "\""), ("D", "it's")])
        );
    }

    #[test]
    fn missing_env_file_is_ignored() {
        let file = TempFile::new(None);
        let mut values = HashMap::new();
        load_env(&file.0, &mut values).unwrap();
        assert!(values.is_empty());
    }

    #[test]
    fn env_file_is_used_with_explicit_environment() {
        let file = TempFile::new(Some("HOTSPOT_SOURCE=usb0\n"));
        let settings =
            load_settings(false, HashMap::new(), Some(&file.0), Overrides::default()).unwrap();
        assert_eq!(settings.source.as_deref(), Some("usb0"));
    }
}
