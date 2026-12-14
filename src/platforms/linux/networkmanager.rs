//! Minimal NetworkManager client over the system D-Bus (replaces `nmcli`).
//!
//! Reference: <https://networkmanager.dev/docs/api/latest/spec.html>
//!
//! [`NetworkManager`] is what the backend needs; [`dbus::Zbus`] implements it
//! on the real bus and the backend tests with an in-memory fake.

use std::collections::BTreeMap;

use crate::error::Result;

pub const NM_BUS: &str = "org.freedesktop.NetworkManager";
pub const NM_PATH: &str = "/org/freedesktop/NetworkManager";
pub const NO_OBJECT: &str = "/";

/// NMDeviceType
pub const DEVICE_TYPE_WIFI: u32 = 2;
/// NMActiveConnectionState
pub const ACTIVE_STATE_ACTIVATING: u32 = 1;
pub const ACTIVE_STATE_ACTIVATED: u32 = 2;
pub const ACTIVE_STATE_DEACTIVATED: u32 = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub path: String,
    pub interface: String,
    pub device_type: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveConnection {
    pub path: String,
    pub id: String,
    pub uuid: String,
    pub kind: String,
    pub state: u32,
    /// The settings object this activation came from.
    pub connection: String,
    pub devices: Vec<String>,
}

/// A connection setting value, as typed on the bus (`s`, `b`, `ay`, `as`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setting {
    Str(String),
    Bool(bool),
    Bytes(Vec<u8>),
    StrList(Vec<String>),
}

/// `a{sa{sv}}`: setting name -> property -> value.
pub type Settings = BTreeMap<String, BTreeMap<String, Setting>>;

/// Connection settings equivalent to `nmcli device wifi hotspot ... band bg`.
pub fn hotspot_settings(name: &str, interface: &str, ssid: &str, password: &str) -> Settings {
    let section = |pairs: Vec<(&str, Setting)>| -> BTreeMap<String, Setting> {
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect()
    };
    let text = |value: &str| Setting::Str(value.to_owned());
    let list = |value: &str| Setting::StrList(vec![value.to_owned()]);
    BTreeMap::from([
        (
            "connection".to_owned(),
            section(vec![
                ("id", text(name)),
                ("type", text("802-11-wireless")),
                ("interface-name", text(interface)),
                ("autoconnect", Setting::Bool(false)),
            ]),
        ),
        (
            "802-11-wireless".to_owned(),
            section(vec![
                ("ssid", Setting::Bytes(ssid.as_bytes().to_vec())),
                ("mode", text("ap")),
                ("band", text("bg")),
                ("security", text("802-11-wireless-security")),
            ]),
        ),
        (
            "802-11-wireless-security".to_owned(),
            section(vec![
                ("key-mgmt", text("wpa-psk")),
                ("psk", text(password)),
                ("proto", list("rsn")),
                ("pairwise", list("ccmp")),
                ("group", list("ccmp")),
            ]),
        ),
        ("ipv4".to_owned(), section(vec![("method", text("shared"))])),
        ("ipv6".to_owned(), section(vec![("method", text("ignore"))])),
    ])
}

/// The NetworkManager objects the backend uses.
pub trait NetworkManager {
    fn devices(&self) -> Result<Vec<Device>>;
    fn active_connections(&self) -> Result<Vec<ActiveConnection>>;
    /// Path of the active connection that owns the default route.
    fn primary_connection(&self) -> Result<Option<String>>;
    fn active_state(&self, active: &str) -> Result<u32>;
    /// `802-11-wireless.ssid` of a settings object.
    fn connection_ssid(&self, connection: &str) -> Result<Vec<u8>>;
    /// Settings objects whose `connection.id` is `name`.
    fn connections_named(&self, name: &str) -> Result<Vec<String>>;
    fn delete_connection(&self, connection: &str) -> Result<()>;
    /// Persist `settings` and activate them on `device`; return the active path.
    fn add_and_activate(&self, settings: &Settings, device: &str) -> Result<String>;
    fn deactivate(&self, active: &str) -> Result<()>;
    /// Current `ipv4.route-metric` of a settings object; `-1` means auto.
    fn connection_route_metric(&self, connection: &str) -> Result<i64>;
    /// Apply `metric` to the connection on `device` without disconnecting.
    fn reapply_with_metric(&self, device: &str, connection: &str, metric: i64) -> Result<()>;

    fn wifi_devices(&self) -> Result<Vec<Device>> {
        Ok(self
            .devices()?
            .into_iter()
            .filter(|device| device.device_type == DEVICE_TYPE_WIFI)
            .collect())
    }
}

#[cfg(target_os = "linux")]
pub mod dbus {
    //! [`NetworkManager`] on the system bus through zbus.

    use std::collections::HashMap;

    use zbus::blocking::Connection;
    use zbus::zvariant::{DynamicType, ObjectPath, OwnedObjectPath, OwnedValue, Value};

    use super::{NM_BUS, NM_PATH, NO_OBJECT, NetworkManager, Setting, Settings};
    use crate::error::{Error, Result};
    use crate::platforms::linux::networkmanager::{ActiveConnection, Device};

    const NM_IFACE: &str = NM_BUS;
    const DEVICE_IFACE: &str = "org.freedesktop.NetworkManager.Device";
    const ACTIVE_IFACE: &str = "org.freedesktop.NetworkManager.Connection.Active";
    const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
    const SETTINGS_IFACE: &str = "org.freedesktop.NetworkManager.Settings";
    const CONNECTION_IFACE: &str = "org.freedesktop.NetworkManager.Settings.Connection";
    const PROPERTIES_IFACE: &str = "org.freedesktop.DBus.Properties";

    pub struct Zbus(Connection);

    impl Zbus {
        pub fn system() -> Result<Self> {
            Connection::system().map(Zbus).map_err(|error| {
                Error::Hotspot(format!("Cannot connect to the system D-Bus: {error}"))
            })
        }

        fn call<B, R>(&self, path: &str, interface: &str, method: &str, body: &B) -> Result<R>
        where
            B: serde::Serialize + DynamicType,
            R: for<'d> serde::Deserialize<'d> + zbus::zvariant::Type,
        {
            let failed = |detail: String| {
                Error::Hotspot(format!("NetworkManager {method} failed: {detail}"))
            };
            let reply = self
                .0
                .call_method(Some(NM_BUS), path, Some(interface), method, body)
                .map_err(|error| {
                    failed(match error {
                        zbus::Error::MethodError(name, _, _)
                            if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown" =>
                        {
                            "NetworkManager is not running".to_owned()
                        }
                        zbus::Error::MethodError(name, detail, _) => {
                            detail.unwrap_or_else(|| name.to_string())
                        }
                        other => other.to_string(),
                    })
                })?;
            reply
                .body()
                .deserialize::<R>()
                .map_err(|error| failed(error.to_string()))
        }

        fn get<T>(&self, path: &str, interface: &str, name: &str) -> Result<T>
        where
            T: TryFrom<OwnedValue>,
            T::Error: std::fmt::Display,
        {
            let value: OwnedValue = self.call(path, PROPERTIES_IFACE, "Get", &(interface, name))?;
            T::try_from(value).map_err(|error| {
                Error::Hotspot(format!("NetworkManager {interface}.{name}: {error}"))
            })
        }

        fn paths(&self, path: &str, interface: &str, name: &str) -> Result<Vec<String>> {
            let paths: Vec<OwnedObjectPath> = self.get(path, interface, name)?;
            Ok(paths.into_iter().map(|path| path.to_string()).collect())
        }

        fn settings(
            &self,
            connection: &str,
        ) -> Result<HashMap<String, HashMap<String, OwnedValue>>> {
            self.call(connection, CONNECTION_IFACE, "GetSettings", &())
        }
    }

    fn value(setting: &Setting) -> Value<'_> {
        match setting {
            Setting::Str(text) => Value::from(text.as_str()),
            Setting::Bool(flag) => Value::from(*flag),
            Setting::Bytes(bytes) => Value::from(bytes.clone()),
            Setting::StrList(items) => Value::from(items.clone()),
        }
    }

    fn object_path(path: &str) -> Result<ObjectPath<'_>> {
        ObjectPath::try_from(path)
            .map_err(|error| Error::Hotspot(format!("Invalid D-Bus path {path}: {error}")))
    }

    impl NetworkManager for Zbus {
        fn devices(&self) -> Result<Vec<Device>> {
            let paths: Vec<OwnedObjectPath> = self.call(NM_PATH, NM_IFACE, "GetDevices", &())?;
            paths
                .into_iter()
                .map(|path| {
                    Ok(Device {
                        interface: self.get(&path, DEVICE_IFACE, "Interface")?,
                        device_type: self.get(&path, DEVICE_IFACE, "DeviceType")?,
                        path: path.to_string(),
                    })
                })
                .collect()
        }

        fn active_connections(&self) -> Result<Vec<ActiveConnection>> {
            self.paths(NM_PATH, NM_IFACE, "ActiveConnections")?
                .into_iter()
                .map(|path| {
                    let connection: OwnedObjectPath =
                        self.get(&path, ACTIVE_IFACE, "Connection")?;
                    Ok(ActiveConnection {
                        id: self.get(&path, ACTIVE_IFACE, "Id")?,
                        uuid: self.get(&path, ACTIVE_IFACE, "Uuid")?,
                        kind: self.get(&path, ACTIVE_IFACE, "Type")?,
                        state: self.get(&path, ACTIVE_IFACE, "State")?,
                        connection: connection.to_string(),
                        devices: self.paths(&path, ACTIVE_IFACE, "Devices")?,
                        path,
                    })
                })
                .collect()
        }

        fn primary_connection(&self) -> Result<Option<String>> {
            let path: OwnedObjectPath = self.get(NM_PATH, NM_IFACE, "PrimaryConnection")?;
            Ok((path.as_str() != NO_OBJECT).then(|| path.to_string()))
        }

        fn active_state(&self, active: &str) -> Result<u32> {
            self.get(active, ACTIVE_IFACE, "State")
        }

        fn connection_ssid(&self, connection: &str) -> Result<Vec<u8>> {
            let mut settings = self.settings(connection)?;
            let ssid = settings
                .get_mut("802-11-wireless")
                .and_then(|wireless| wireless.remove("ssid"));
            Ok(ssid
                .and_then(|ssid| Vec::<u8>::try_from(ssid).ok())
                .unwrap_or_default())
        }

        fn connections_named(&self, name: &str) -> Result<Vec<String>> {
            let paths: Vec<OwnedObjectPath> =
                self.call(SETTINGS_PATH, SETTINGS_IFACE, "ListConnections", &())?;
            let mut named = Vec::new();
            for path in paths {
                let settings = self.settings(&path)?;
                let id = settings
                    .get("connection")
                    .and_then(|c| c.get("id"))
                    .and_then(|id| String::try_from(id.clone()).ok());
                if id.as_deref() == Some(name) {
                    named.push(path.to_string());
                }
            }
            Ok(named)
        }

        fn delete_connection(&self, connection: &str) -> Result<()> {
            self.call(connection, CONNECTION_IFACE, "Delete", &())
        }

        fn add_and_activate(&self, settings: &Settings, device: &str) -> Result<String> {
            let body: HashMap<&str, HashMap<&str, Value<'_>>> = settings
                .iter()
                .map(|(name, section)| {
                    (
                        name.as_str(),
                        section
                            .iter()
                            .map(|(key, setting)| (key.as_str(), value(setting)))
                            .collect(),
                    )
                })
                .collect();
            let (_connection, active): (OwnedObjectPath, OwnedObjectPath) = self.call(
                NM_PATH,
                NM_IFACE,
                "AddAndActivateConnection",
                &(body, object_path(device)?, object_path(NO_OBJECT)?),
            )?;
            Ok(active.to_string())
        }

        fn deactivate(&self, active: &str) -> Result<()> {
            self.call(
                NM_PATH,
                NM_IFACE,
                "DeactivateConnection",
                &(object_path(active)?,),
            )
        }

        fn connection_route_metric(&self, connection: &str) -> Result<i64> {
            let settings = self.settings(connection)?;
            Ok(settings
                .get("ipv4")
                .and_then(|s| s.get("route-metric"))
                .and_then(|v| i64::try_from(v.clone()).ok())
                .unwrap_or(-1))
        }

        fn reapply_with_metric(&self, device: &str, connection: &str, metric: i64) -> Result<()> {
            let mut settings = self.settings(connection)?;
            // Strip secrets so NM does not reject the call on a plain DHCP connection.
            if let Some(security) = settings.get_mut("802-11-wireless-security") {
                security.remove("psk");
                security.remove("wep-key0");
            }
            settings
                .entry("ipv4".to_owned())
                .or_default()
                .insert("route-metric".to_owned(), OwnedValue::from(metric));
            self.call(device, DEVICE_IFACE, "Reapply", &(settings, 0u64, 0u32))
        }
    }

    /// Connects on first use, so commands that never touch NetworkManager
    /// (`driver`) work without it.
    #[derive(Default)]
    pub struct LazyZbus(std::cell::OnceCell<Zbus>);

    impl LazyZbus {
        fn bus(&self) -> Result<&Zbus> {
            if let Some(bus) = self.0.get() {
                return Ok(bus);
            }
            let bus = Zbus::system()?;
            Ok(self.0.get_or_init(|| bus))
        }
    }

    impl NetworkManager for LazyZbus {
        fn devices(&self) -> Result<Vec<Device>> {
            self.bus()?.devices()
        }
        fn active_connections(&self) -> Result<Vec<ActiveConnection>> {
            self.bus()?.active_connections()
        }
        fn primary_connection(&self) -> Result<Option<String>> {
            self.bus()?.primary_connection()
        }
        fn active_state(&self, active: &str) -> Result<u32> {
            self.bus()?.active_state(active)
        }
        fn connection_ssid(&self, connection: &str) -> Result<Vec<u8>> {
            self.bus()?.connection_ssid(connection)
        }
        fn connections_named(&self, name: &str) -> Result<Vec<String>> {
            self.bus()?.connections_named(name)
        }
        fn delete_connection(&self, connection: &str) -> Result<()> {
            self.bus()?.delete_connection(connection)
        }
        fn add_and_activate(&self, settings: &Settings, device: &str) -> Result<String> {
            self.bus()?.add_and_activate(settings, device)
        }
        fn deactivate(&self, active: &str) -> Result<()> {
            self.bus()?.deactivate(active)
        }
        fn connection_route_metric(&self, connection: &str) -> Result<i64> {
            self.bus()?.connection_route_metric(connection)
        }
        fn reapply_with_metric(&self, device: &str, connection: &str, metric: i64) -> Result<()> {
            self.bus()?.reapply_with_metric(device, connection, metric)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use zbus::zvariant::{Signature, serialized::Context, to_bytes};

        #[test]
        fn hotspot_settings_serialise_as_dbus_signature() {
            let settings = super::super::hotspot_settings("hs", "wlan0", "Demo", "password");
            let body: HashMap<&str, HashMap<&str, Value<'_>>> = settings
                .iter()
                .map(|(name, section)| {
                    (
                        name.as_str(),
                        section
                            .iter()
                            .map(|(k, s)| (k.as_str(), value(s)))
                            .collect(),
                    )
                })
                .collect();
            let message = (
                body,
                object_path("/dev/1").unwrap(),
                object_path("/").unwrap(),
            );
            assert_eq!(
                message.signature(),
                Signature::try_from("(a{sa{sv}}oo)").unwrap()
            );
            let context = Context::new_dbus(zbus::zvariant::LE, 0);
            assert!(!to_bytes(context, &message).unwrap().is_empty());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotspot_settings_use_wpa2_only() {
        let settings = hotspot_settings("hs", "wlan0", "Café", "password");
        let security = &settings["802-11-wireless-security"];
        assert_eq!(security["key-mgmt"], Setting::Str("wpa-psk".into()));
        assert_eq!(security["proto"], Setting::StrList(vec!["rsn".into()]));
        assert_eq!(
            settings["802-11-wireless"]["ssid"],
            Setting::Bytes("Café".as_bytes().to_vec())
        );
        assert_eq!(settings["connection"]["autoconnect"], Setting::Bool(false));
    }
}
