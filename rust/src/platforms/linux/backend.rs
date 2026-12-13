//! Manage a NetworkManager hotspot profile through D-Bus.

use std::cell::RefCell;
use std::time::Duration;

use super::networkmanager::{
    ACTIVE_STATE_ACTIVATED, ACTIVE_STATE_DEACTIVATED, ActiveConnection, Device, NetworkManager,
    hotspot_settings,
};
use crate::backend::HotspotBackend;
use crate::config::HotspotSettings;
use crate::error::{Error, Result, quote};
use crate::models::{DriverStatus, HotspotStatus, Phone, Source, Transmitter};
use crate::selection::{Candidate, find_one};

pub const CONNECTION_NAME: &str = "hotspot-share";
pub const ACTIVATION_TIMEOUT: Duration = Duration::from_secs(30);
pub const POLL_INTERVAL: Duration = Duration::from_millis(500);
const IGNORED_SOURCE_TYPES: [&str; 3] = ["loopback", "bridge", "tun"];

/// What the backend needs from the machine besides NetworkManager.
pub trait Host {
    /// Stations associated with `interface` (nl80211).
    fn station_count(&self, interface: &str) -> std::io::Result<usize>;
    /// The phone behind network `interface`, if it is one (sysfs).
    fn identify_phone(&self, interface: &str) -> Option<Phone>;
    fn iphone_status(&self) -> DriverStatus;
    fn android_status(&self) -> DriverStatus;
    fn sleep(&self, duration: Duration);
}

impl Candidate for Device {
    fn keys(&self) -> Vec<&str> {
        vec![&self.interface]
    }
    fn label(&self) -> String {
        self.interface.clone()
    }
}

impl Candidate for Source {
    fn keys(&self) -> Vec<&str> {
        [self.name.as_str(), self.id.as_str()]
            .into_iter()
            .chain(self.adapter.split(", "))
            .chain(self.phone.as_ref().and_then(|p| p.name.as_deref()))
            .collect()
    }
    fn label(&self) -> String {
        format!("{} ({})", self.name, self.adapter)
    }
}

/// Metric applied to the upstream source while the hotspot is running,
/// to make it the primary route for NM's masquerade.
const NAT_METRIC: i64 = 50;

/// State saved during `start` so `stop` can restore the upstream metric.
struct NatState {
    /// Settings-object path of the upstream connection.
    settings: String,
    /// Device path for `Device.Reapply`.
    device: String,
    /// Original `ipv4.route-metric`; `-1` means auto.
    original_metric: i64,
}

/// `interface` selects the Wi-Fi device; `source` can be any active connection.
///
/// When the chosen source is not the current default route, the backend
/// temporarily lowers its `ipv4.route-metric` via `Device.Reapply` so that
/// NetworkManager's `ipv4.method=shared` masquerade flows through it.
/// The original metric is restored when the hotspot is stopped.
pub struct LinuxHotspotBackend<N: NetworkManager, H: Host> {
    settings: HotspotSettings,
    nm: N,
    host: H,
    /// Non-None while the hotspot is running with a promoted source metric.
    nat: RefCell<Option<NatState>>,
}

impl<N: NetworkManager, H: Host> LinuxHotspotBackend<N, H> {
    pub fn new(settings: HotspotSettings, nm: N, host: H) -> Self {
        Self {
            settings,
            nm,
            host,
            nat: RefCell::new(None),
        }
    }

    fn active_hotspot(&self) -> Result<Option<ActiveConnection>> {
        Ok(self
            .nm
            .active_connections()?
            .into_iter()
            .find(|active| active.id == CONNECTION_NAME))
    }

    fn select_device(&self) -> Result<Device> {
        let mut devices = self.nm.wifi_devices()?;
        if devices.is_empty() {
            return Err(Error::Hotspot("No Wi-Fi card found.".to_owned()));
        }
        let Some(query) = self.settings.interface.as_deref() else {
            return Ok(devices.swap_remove(0));
        };
        Ok(find_one(&devices, query, "Wi-Fi card")?.clone())
    }

    /// Validate the requested source and, if it is not already the default
    /// route, return a [`NatState`] so the caller can lower its metric.
    fn prepare_nat(&self, transmitter: &Device, query: &str) -> Result<Option<NatState>> {
        let sources = self.list_sources()?;
        let source = find_one(&sources, query, "Source")?;
        if source
            .adapter
            .split(", ")
            .any(|name| name == transmitter.interface)
        {
            return Err(Error::Hotspot(format!(
                "{} is the source's own device; pick another Wi-Fi card with --interface.",
                transmitter.interface
            )));
        }
        if source.primary {
            return Ok(None);
        }
        let active = self
            .nm
            .active_connections()?
            .into_iter()
            .find(|a| a.uuid == source.id)
            .ok_or_else(|| {
                Error::Hotspot(format!(
                    "Source {} connection not found.",
                    quote(&source.name)
                ))
            })?;
        let device = active
            .devices
            .first()
            .ok_or_else(|| {
                Error::Hotspot(format!("Source {} has no device.", quote(&source.name)))
            })?
            .clone();
        let original_metric = self.nm.connection_route_metric(&active.connection)?;
        Ok(Some(NatState {
            settings: active.connection,
            device,
            original_metric,
        }))
    }

    /// Poll `active` until it is activated, like `nmcli` does before returning.
    fn wait_activated(&self, active: &str) -> Result<()> {
        let mut waited = Duration::ZERO;
        loop {
            // The object vanishing means activation failed.
            let state = self
                .nm
                .active_state(active)
                .unwrap_or(ACTIVE_STATE_DEACTIVATED);
            if state == ACTIVE_STATE_ACTIVATED {
                return Ok(());
            }
            if state > ACTIVE_STATE_ACTIVATED {
                return Err(Error::Hotspot(
                    "NetworkManager could not activate the hotspot. Check that the Wi-Fi card supports AP mode \
                     (`iw list`)."
                        .to_owned(),
                ));
            }
            if waited >= ACTIVATION_TIMEOUT {
                return Err(Error::Hotspot(format!(
                    "Timed out after {}s waiting for the hotspot to activate.",
                    ACTIVATION_TIMEOUT.as_secs()
                )));
            }
            self.host.sleep(POLL_INTERVAL);
            waited += POLL_INTERVAL;
        }
    }
}

impl<N: NetworkManager, H: Host> HotspotBackend for LinuxHotspotBackend<N, H> {
    fn list_transmitters(&self) -> Result<Vec<Transmitter>> {
        Ok(self
            .nm
            .wifi_devices()?
            .into_iter()
            .map(|device| Transmitter {
                name: device.interface,
                description: String::new(),
                id: device.path,
            })
            .collect())
    }

    fn list_sources(&self) -> Result<Vec<Source>> {
        let devices = self.nm.devices()?;
        let interface = |path: &String| {
            devices
                .iter()
                .find(|device| device.path == *path)
                .map_or_else(|| path.clone(), |d| d.interface.clone())
        };
        let primary = self.nm.primary_connection()?;
        Ok(self
            .nm
            .active_connections()?
            .into_iter()
            .filter(|active| {
                active.id != CONNECTION_NAME
                    && !IGNORED_SOURCE_TYPES.contains(&active.kind.as_str())
            })
            .map(|active| {
                let names: Vec<String> = active.devices.iter().map(interface).collect();
                Source {
                    adapter: if names.is_empty() {
                        "-".to_owned()
                    } else {
                        names.join(", ")
                    },
                    phone: names.iter().find_map(|name| self.host.identify_phone(name)),
                    connected: active.state == ACTIVE_STATE_ACTIVATED,
                    primary: primary.as_deref() == Some(active.path.as_str()),
                    name: active.id,
                    id: active.uuid,
                }
            })
            .collect())
    }

    fn start(&self) -> Result<bool> {
        if self.active_hotspot()?.is_some() {
            return Ok(false);
        }
        let device = self.select_device()?;
        let nat = if let Some(query) = self.settings.source.as_deref() {
            self.prepare_nat(&device, query)?
        } else {
            None
        };
        if let Some(ref state) = nat {
            self.nm
                .reapply_with_metric(&state.device, &state.settings, NAT_METRIC)?;
        }
        for path in self.nm.connections_named(CONNECTION_NAME)? {
            self.nm.delete_connection(&path)?; // recreate so SSID/password changes apply
        }
        let settings = hotspot_settings(
            CONNECTION_NAME,
            &device.interface,
            self.settings.ssid.as_deref().unwrap_or_default(),
            self.settings.password.as_deref().unwrap_or_default(),
        );
        let active = self.nm.add_and_activate(&settings, &device.path)?;
        *self.nat.borrow_mut() = nat;
        self.wait_activated(&active)?;
        Ok(true)
    }

    fn stop(&self) -> Result<bool> {
        let Some(active) = self.active_hotspot()? else {
            return Ok(false);
        };
        self.nm.deactivate(&active.path)?;
        if let Some(state) = self.nat.borrow_mut().take() {
            // Best-effort: failure here does not affect the hotspot being stopped.
            let _ =
                self.nm
                    .reapply_with_metric(&state.device, &state.settings, state.original_metric);
        }
        Ok(true)
    }

    fn status(&self) -> Result<HotspotStatus> {
        let Some(active) = self.active_hotspot()? else {
            return Ok(HotspotStatus::default());
        };
        let devices = self.nm.devices()?;
        let interface = active
            .devices
            .iter()
            .find_map(|path| devices.iter().find(|device| device.path == *path))
            .map(|device| device.interface.clone());
        let ssid = self.nm.connection_ssid(&active.connection)?;
        Ok(HotspotStatus {
            active: true,
            ssid: Some(String::from_utf8_lossy(&ssid).into_owned()),
            clients: interface
                .as_deref()
                .and_then(|name| self.host.station_count(name).ok())
                .map(|n| n as u32),
            transmitter: interface,
            max_clients: None,
        })
    }

    fn driver_statuses(&self) -> Result<Vec<DriverStatus>> {
        Ok(vec![self.host.iphone_status(), self.host.android_status()])
    }

    fn forget(&self) -> Result<()> {
        self.stop()?;
        for path in self.nm.connections_named(CONNECTION_NAME)? {
            self.nm.delete_connection(&path)?;
        }
        Ok(())
    }

    fn install_driver(
        &self,
        _force: bool,
        _progress: &mut dyn FnMut(&str),
    ) -> Result<Option<String>> {
        const NOTE: &str = "Linux uses the in-kernel ipheth driver; nothing to download.";
        let status = self.host.iphone_status();
        if status.installed {
            return Ok(Some(NOTE.to_owned()));
        }
        Err(Error::Hotspot(format!("{NOTE} {}", status.hints.join(" "))))
    }
}

#[cfg(target_os = "linux")]
pub use real::RealHost;

#[cfg(target_os = "linux")]
mod real {
    use std::path::Path;
    use std::time::Duration;

    use super::super::{nl80211, sysfs};
    use super::Host;
    use crate::models::{DriverStatus, Phone, PhoneKind};
    use crate::usbmux;

    /// The running machine: `/sys`, `/lib/modules`, `$PATH` and nl80211.
    pub struct RealHost;

    impl Host for RealHost {
        fn station_count(&self, interface: &str) -> std::io::Result<usize> {
            nl80211::station_count(interface)
        }
        fn identify_phone(&self, interface: &str) -> Option<Phone> {
            let root = Path::new("/");
            let mut phone = sysfs::identify(interface, root)?;
            if phone.kind == PhoneKind::IPhone
                && let Some(serial) = sysfs::iphone_serial(interface, root)
            {
                let norm = usbmux::normalize_serial(&serial);
                phone.name = usbmux::connected_devices_unix()
                    .into_iter()
                    .find(|d| d.serial == norm)
                    .map(|d| d.name);
            }
            Some(phone)
        }
        fn iphone_status(&self) -> DriverStatus {
            let root = Path::new("/");
            let path = std::env::var_os("PATH");
            sysfs::iphone_status(
                root,
                sysfs::kernel_release(root).as_deref(),
                path.as_deref(),
            )
        }
        fn android_status(&self) -> DriverStatus {
            let root = Path::new("/");
            sysfs::android_status(root, sysfs::kernel_release(root).as_deref())
        }
        fn sleep(&self, duration: Duration) {
            std::thread::sleep(duration);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::PhoneKind;
    use crate::platforms::linux::networkmanager::{
        ACTIVE_STATE_ACTIVATING, DEVICE_TYPE_WIFI, NM_PATH, Setting, Settings,
    };
    use std::cell::RefCell;
    use std::collections::{BTreeMap, HashMap, VecDeque};

    const ETHERNET_TYPE: u32 = 1;
    const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";

    /// In-memory model of the NetworkManager objects the backend uses.
    #[derive(Default)]
    struct State {
        devices: BTreeMap<String, Device>,
        active: BTreeMap<String, ActiveConnection>,
        connections: BTreeMap<String, Settings>,
        primary: Option<String>,
        calls: Vec<&'static str>,
        /// Metrics passed to each `reapply_with_metric` call, in order.
        reapply_metrics: Vec<i64>,
        /// States reported while an activation is in progress; empty means "still activating".
        activation_states: VecDeque<u32>,
        next: usize,
    }

    #[derive(Default)]
    struct FakeNetworkManager(RefCell<State>);

    fn ethernet_settings(name: &str) -> Settings {
        BTreeMap::from([(
            "connection".to_owned(),
            BTreeMap::from([
                ("id".to_owned(), Setting::Str(name.into())),
                ("type".to_owned(), Setting::Str("802-3-ethernet".into())),
            ]),
        )])
    }

    fn id_of(settings: &Settings) -> String {
        match settings.get("connection").and_then(|c| c.get("id")) {
            Some(Setting::Str(id)) => id.clone(),
            _ => String::new(),
        }
    }

    impl FakeNetworkManager {
        fn add_device(&self, interface: &str, device_type: u32) -> String {
            let mut state = self.0.borrow_mut();
            let path = format!("{NM_PATH}/Devices/{}", state.devices.len() + 1);
            state.devices.insert(
                path.clone(),
                Device {
                    path: path.clone(),
                    interface: interface.into(),
                    device_type,
                },
            );
            path
        }

        fn add_connection(&self, settings: Settings) -> String {
            let mut state = self.0.borrow_mut();
            state.next += 1;
            let path = format!("{SETTINGS_PATH}/{}", state.next);
            state.connections.insert(path.clone(), settings);
            path
        }

        fn activate(
            &self,
            connection: &str,
            devices: &[&str],
            kind: &str,
            state_value: u32,
        ) -> String {
            let mut state = self.0.borrow_mut();
            state.next += 1;
            let path = format!("{NM_PATH}/ActiveConnection/{}", state.next);
            let id = id_of(&state.connections[connection]);
            state.active.insert(
                path.clone(),
                ActiveConnection {
                    path: path.clone(),
                    uuid: format!("uuid-{id}"),
                    id,
                    kind: kind.into(),
                    state: state_value,
                    connection: connection.into(),
                    devices: devices.iter().map(|d| d.to_string()).collect(),
                },
            );
            path
        }

        fn methods(&self) -> Vec<&'static str> {
            self.0.borrow().calls.clone()
        }

        fn hotspot_connection(&self) -> Settings {
            let state = self.0.borrow();
            let mut found = state
                .connections
                .values()
                .filter(|s| id_of(s) == CONNECTION_NAME);
            let settings = found.next().expect("one hotspot profile").clone();
            assert!(found.next().is_none());
            settings
        }
    }

    impl NetworkManager for &FakeNetworkManager {
        fn devices(&self) -> Result<Vec<Device>> {
            Ok(self.0.borrow().devices.values().cloned().collect())
        }
        fn active_connections(&self) -> Result<Vec<ActiveConnection>> {
            Ok(self.0.borrow().active.values().cloned().collect())
        }
        fn primary_connection(&self) -> Result<Option<String>> {
            Ok(self.0.borrow().primary.clone())
        }
        fn active_state(&self, active: &str) -> Result<u32> {
            let mut state = self.0.borrow_mut();
            let current = state
                .active
                .get(active)
                .ok_or_else(|| Error::Hotspot("UnknownObject".into()))?
                .state;
            if current != ACTIVE_STATE_ACTIVATING {
                return Ok(current);
            }
            let next = state
                .activation_states
                .pop_front()
                .unwrap_or(ACTIVE_STATE_ACTIVATING);
            state.active.get_mut(active).expect("checked above").state = next;
            Ok(next)
        }
        fn connection_ssid(&self, connection: &str) -> Result<Vec<u8>> {
            match &self.0.borrow().connections[connection]["802-11-wireless"]["ssid"] {
                Setting::Bytes(ssid) => Ok(ssid.clone()),
                other => panic!("ssid is {other:?}"),
            }
        }
        fn connections_named(&self, name: &str) -> Result<Vec<String>> {
            let state = self.0.borrow();
            Ok(state
                .connections
                .iter()
                .filter(|(_, s)| id_of(s) == name)
                .map(|(path, _)| path.clone())
                .collect())
        }
        fn delete_connection(&self, connection: &str) -> Result<()> {
            let mut state = self.0.borrow_mut();
            state.calls.push("Delete");
            state.connections.remove(connection);
            Ok(())
        }
        fn add_and_activate(&self, settings: &Settings, device: &str) -> Result<String> {
            self.0.borrow_mut().calls.push("AddAndActivateConnection");
            let connection = self.add_connection(settings.clone());
            Ok(self.activate(
                &connection,
                &[device],
                "802-11-wireless",
                ACTIVE_STATE_ACTIVATING,
            ))
        }
        fn deactivate(&self, active: &str) -> Result<()> {
            let mut state = self.0.borrow_mut();
            state.calls.push("DeactivateConnection");
            state.active.remove(active);
            Ok(())
        }
        fn connection_route_metric(&self, _connection: &str) -> Result<i64> {
            Ok(-1)
        }
        fn reapply_with_metric(&self, _device: &str, _connection: &str, metric: i64) -> Result<()> {
            let mut state = self.0.borrow_mut();
            state.calls.push("ReapplyWithMetric");
            state.reapply_metrics.push(metric);
            Ok(())
        }
    }

    #[derive(Default)]
    struct FakeHost {
        stations: HashMap<&'static str, usize>,
        phones: HashMap<&'static str, Phone>,
        iphone_installed: bool,
        sleeps: RefCell<Vec<Duration>>,
    }

    impl Host for FakeHost {
        fn station_count(&self, interface: &str) -> std::io::Result<usize> {
            self.stations
                .get(interface)
                .copied()
                .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::PermissionDenied))
        }
        fn identify_phone(&self, interface: &str) -> Option<Phone> {
            self.phones.get(interface).cloned()
        }
        fn iphone_status(&self) -> DriverStatus {
            DriverStatus {
                installed: self.iphone_installed,
                name: "ipheth".into(),
                version: None,
                hints: if self.iphone_installed {
                    Vec::new()
                } else {
                    vec!["usbmuxd missing".into()]
                },
                device: PhoneKind::IPhone,
                detail: None,
            }
        }
        fn android_status(&self) -> DriverStatus {
            DriverStatus {
                installed: true,
                name: "rndis_host".into(),
                version: None,
                hints: Vec::new(),
                device: PhoneKind::Android,
                detail: None,
            }
        }
        fn sleep(&self, duration: Duration) {
            self.sleeps.borrow_mut().push(duration);
        }
    }

    fn bus() -> FakeNetworkManager {
        let bus = FakeNetworkManager::default();
        let eth = bus.add_device("eth0", ETHERNET_TYPE);
        bus.add_device("wlan0", DEVICE_TYPE_WIFI);
        bus.add_device("wlan1", DEVICE_TYPE_WIFI);
        let wired = bus.add_connection(ethernet_settings("Wired"));
        let primary = bus.activate(&wired, &[&eth], "802-3-ethernet", ACTIVE_STATE_ACTIVATED);
        {
            let mut state = bus.0.borrow_mut();
            state.primary = Some(primary);
            state.activation_states = VecDeque::from([ACTIVE_STATE_ACTIVATED]);
        }
        bus
    }

    fn settings(interface: Option<&str>, source: Option<&str>) -> HotspotSettings {
        HotspotSettings {
            ssid: Some("Demo".into()),
            password: Some("password".into()),
            interface: interface.map(Into::into),
            source: source.map(Into::into),
        }
    }

    fn backend(
        bus: &FakeNetworkManager,
        host: FakeHost,
    ) -> LinuxHotspotBackend<&FakeNetworkManager, FakeHost> {
        backend_with(bus, host, None, None)
    }

    fn backend_with<'a>(
        bus: &'a FakeNetworkManager,
        host: FakeHost,
        interface: Option<&str>,
        source: Option<&str>,
    ) -> LinuxHotspotBackend<&'a FakeNetworkManager, FakeHost> {
        LinuxHotspotBackend::new(settings(interface, source), bus, host)
    }

    fn error(result: Result<impl std::fmt::Debug>) -> String {
        result.expect_err("expected an error").to_string()
    }

    #[test]
    fn list_transmitters_only_returns_wifi() {
        let bus = bus();
        let names: Vec<String> = backend(&bus, FakeHost::default())
            .list_transmitters()
            .unwrap()
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(names, ["wlan0", "wlan1"]);
    }

    #[test]
    fn list_sources_marks_primary_and_skips_hotspot() {
        let bus = bus();
        backend(&bus, FakeHost::default()).start().unwrap();
        let sources = backend(&bus, FakeHost::default()).list_sources().unwrap();
        let [source] = sources.as_slice() else {
            panic!("{sources:?}")
        };
        assert_eq!(
            (
                source.name.as_str(),
                source.adapter.as_str(),
                source.connected,
                source.primary
            ),
            ("Wired", "eth0", true, true)
        );
        assert_eq!(source.phone, None);
    }

    #[test]
    fn list_sources_labels_phones_by_their_interface() {
        let bus = bus();
        let usb0 = bus.add_device("usb0", ETHERNET_TYPE);
        let pixel = bus.add_connection(ethernet_settings("Pixel"));
        bus.activate(&pixel, &[&usb0], "802-3-ethernet", ACTIVE_STATE_ACTIVATED);
        let phone = Phone {
            kind: PhoneKind::Android,
            name: Some("Pixel 6".into()),
        };
        let host = FakeHost {
            phones: HashMap::from([("usb0", phone.clone())]),
            ..Default::default()
        };
        let sources: HashMap<String, Option<Phone>> = backend(&bus, host)
            .list_sources()
            .unwrap()
            .into_iter()
            .map(|s| (s.name, s.phone))
            .collect();
        assert_eq!(
            sources,
            HashMap::from([("Wired".into(), None), ("Pixel".into(), Some(phone))])
        );
    }

    #[test]
    fn list_sources_labels_iphone_by_its_name() {
        let bus = bus();
        let usb0 = bus.add_device("usb0", ETHERNET_TYPE);
        let iphone_conn = bus.add_connection(ethernet_settings("iPhone USB"));
        bus.activate(
            &iphone_conn,
            &[&usb0],
            "802-3-ethernet",
            ACTIVE_STATE_ACTIVATED,
        );
        let phone = Phone {
            kind: PhoneKind::IPhone,
            name: Some("Alexandre's iPhone".into()),
        };
        let host = FakeHost {
            phones: HashMap::from([("usb0", phone.clone())]),
            ..Default::default()
        };
        let sources: HashMap<String, Option<Phone>> = backend(&bus, host)
            .list_sources()
            .unwrap()
            .into_iter()
            .map(|s| (s.name, s.phone))
            .collect();
        assert_eq!(
            sources["iPhone USB"],
            Some(Phone {
                kind: PhoneKind::IPhone,
                name: Some("Alexandre's iPhone".into()),
            })
        );
    }

    #[test]
    fn ignored_connection_types_are_not_sources() {
        let bus = bus();
        let lo = bus.add_connection(ethernet_settings("lo"));
        bus.activate(&lo, &[], "loopback", ACTIVE_STATE_ACTIVATED);
        let docker = bus.add_connection(ethernet_settings("docker0"));
        bus.activate(&docker, &[], "bridge", ACTIVE_STATE_ACTIVATED);
        let vpn = bus.add_connection(ethernet_settings("vpn"));
        bus.activate(&vpn, &[], "vpn", ACTIVE_STATE_ACTIVATED);
        let names: Vec<(String, String)> = backend(&bus, FakeHost::default())
            .list_sources()
            .unwrap()
            .into_iter()
            .map(|s| (s.name, s.adapter))
            .collect();
        assert_eq!(
            names,
            [
                ("Wired".to_owned(), "eth0".to_owned()),
                ("vpn".to_owned(), "-".to_owned())
            ]
        );
    }

    #[test]
    fn driver_statuses_cover_iphone_and_android() {
        let bus = bus();
        let devices: Vec<PhoneKind> = backend(&bus, FakeHost::default())
            .driver_statuses()
            .unwrap()
            .into_iter()
            .map(|s| s.device)
            .collect();
        assert_eq!(devices, [PhoneKind::IPhone, PhoneKind::Android]);
    }

    #[test]
    fn start_uses_first_wifi_card_by_default() {
        let bus = bus();
        assert!(backend(&bus, FakeHost::default()).start().unwrap());
        let settings = bus.hotspot_connection();
        assert_eq!(
            settings["connection"]["interface-name"],
            Setting::Str("wlan0".into())
        );
        assert_eq!(
            settings["802-11-wireless"]["ssid"],
            Setting::Bytes(b"Demo".to_vec())
        );
        assert_eq!(
            settings["802-11-wireless"]["mode"],
            Setting::Str("ap".into())
        );
        assert_eq!(
            settings["802-11-wireless"]["band"],
            Setting::Str("bg".into())
        );
        assert_eq!(
            settings["802-11-wireless-security"]["psk"],
            Setting::Str("password".into())
        );
        assert_eq!(settings["ipv4"]["method"], Setting::Str("shared".into()));
    }

    #[test]
    fn start_honours_interface_case_insensitively() {
        let bus = bus();
        backend_with(&bus, FakeHost::default(), Some("WLAN1"), None)
            .start()
            .unwrap();
        assert_eq!(
            bus.hotspot_connection()["connection"]["interface-name"],
            Setting::Str("wlan1".into())
        );
    }

    #[test]
    fn start_with_unknown_interface_lists_cards() {
        let bus = bus();
        let message = error(backend_with(&bus, FakeHost::default(), Some("wlan9"), None).start());
        assert!(message.ends_with("Available: wlan0, wlan1"), "{message}");
        assert!(!bus.methods().contains(&"AddAndActivateConnection"));
    }

    #[test]
    fn start_without_wifi_cards() {
        let bus = bus();
        bus.0
            .borrow_mut()
            .devices
            .retain(|_, device| device.device_type != DEVICE_TYPE_WIFI);
        assert_eq!(
            error(backend(&bus, FakeHost::default()).start()),
            "No Wi-Fi card found."
        );
    }

    #[test]
    fn start_recreates_previous_profile() {
        let bus = bus();
        let stale = bus.add_connection(ethernet_settings(CONNECTION_NAME));
        backend(&bus, FakeHost::default()).start().unwrap();
        assert!(!bus.0.borrow().connections.contains_key(&stale));
        let methods = bus.methods();
        let position = |name| methods.iter().position(|m| *m == name).unwrap();
        assert!(position("Delete") < position("AddAndActivateConnection"));
    }

    #[test]
    fn start_is_idempotent() {
        let bus = bus();
        backend(&bus, FakeHost::default()).start().unwrap();
        assert!(!backend(&bus, FakeHost::default()).start().unwrap());
        assert_eq!(
            bus.methods()
                .iter()
                .filter(|m| **m == "AddAndActivateConnection")
                .count(),
            1
        );
    }

    #[test]
    fn start_waits_for_activation() {
        let bus = bus();
        bus.0.borrow_mut().activation_states = VecDeque::from([
            ACTIVE_STATE_ACTIVATING,
            ACTIVE_STATE_ACTIVATING,
            ACTIVE_STATE_ACTIVATED,
        ]);
        let backend = backend(&bus, FakeHost::default());
        backend.start().unwrap();
        assert_eq!(
            *backend.host.sleeps.borrow(),
            [POLL_INTERVAL, POLL_INTERVAL]
        );
    }

    #[test]
    fn start_reports_failed_activation() {
        let bus = bus();
        bus.0.borrow_mut().activation_states = VecDeque::from([ACTIVE_STATE_DEACTIVATED]);
        assert!(error(backend(&bus, FakeHost::default()).start()).contains("AP mode"));
    }

    #[test]
    fn start_times_out() {
        let bus = bus();
        bus.0.borrow_mut().activation_states.clear();
        let backend = backend(&bus, FakeHost::default());
        assert_eq!(
            error(backend.start()),
            "Timed out after 30s waiting for the hotspot to activate."
        );
        assert_eq!(backend.host.sleeps.borrow().len(), 60);
    }

    #[test]
    fn source_can_be_chosen_by_phone_name() {
        let bus = bus();
        let usb0 = bus.add_device("usb0", ETHERNET_TYPE);
        let iphone_conn = bus.add_connection(ethernet_settings("Conexão cabeada 1"));
        // Not made primary — the backend must handle non-primary sources now.
        bus.activate(
            &iphone_conn,
            &[&usb0],
            "802-3-ethernet",
            ACTIVE_STATE_ACTIVATED,
        );
        let host = FakeHost {
            phones: HashMap::from([(
                "usb0",
                Phone {
                    kind: PhoneKind::IPhone,
                    name: Some("iPhone de Alexandre".into()),
                },
            )]),
            ..Default::default()
        };
        backend_with(&bus, host, None, Some("iPhone de Alexandre"))
            .start()
            .unwrap();
    }

    #[test]
    fn start_lowers_metric_for_non_primary_source() {
        let bus = bus();
        let usb = bus.add_device("usb0", ETHERNET_TYPE);
        let iphone = bus.add_connection(ethernet_settings("iPhone USB"));
        bus.activate(&iphone, &[&usb], "802-3-ethernet", ACTIVE_STATE_ACTIVATED);
        // Non-primary source now succeeds; NM Reapply is called to lower the metric.
        backend_with(&bus, FakeHost::default(), None, Some("iphone usb"))
            .start()
            .unwrap();
        let metrics = bus.0.borrow().reapply_metrics.clone();
        assert_eq!(
            metrics,
            [NAT_METRIC],
            "metric should be lowered to {NAT_METRIC}"
        );
    }

    #[test]
    fn stop_restores_source_metric() {
        let bus = bus();
        let usb = bus.add_device("usb0", ETHERNET_TYPE);
        let iphone = bus.add_connection(ethernet_settings("iPhone USB"));
        bus.activate(&iphone, &[&usb], "802-3-ethernet", ACTIVE_STATE_ACTIVATED);
        let backend = backend_with(&bus, FakeHost::default(), None, Some("iphone usb"));
        backend.start().unwrap();
        backend.stop().unwrap();
        let metrics = bus.0.borrow().reapply_metrics.clone();
        // First call lowers to NAT_METRIC; second call restores to -1 (auto).
        assert_eq!(
            metrics,
            [NAT_METRIC, -1],
            "metric should be restored to -1 (auto)"
        );
    }

    #[test]
    fn source_cannot_be_the_transmitter() {
        let bus = bus();
        let home = bus.add_connection(ethernet_settings("Home Wi-Fi"));
        let wlan0 = format!("{NM_PATH}/Devices/2");
        let primary = bus.activate(&home, &[&wlan0], "802-11-wireless", ACTIVE_STATE_ACTIVATED);
        bus.0.borrow_mut().primary = Some(primary);
        let message =
            error(backend_with(&bus, FakeHost::default(), None, Some("Home Wi-Fi")).start());
        assert!(message.contains("source's own device"), "{message}");
    }

    #[test]
    fn unknown_source_lists_candidates() {
        let bus = bus();
        let message = error(backend_with(&bus, FakeHost::default(), None, Some("nope")).start());
        assert!(message.ends_with("Available: Wired (eth0)"), "{message}");
    }

    #[test]
    fn stop() {
        let bus = bus();
        assert!(!backend(&bus, FakeHost::default()).stop().unwrap());
        backend(&bus, FakeHost::default()).start().unwrap();
        assert!(backend(&bus, FakeHost::default()).stop().unwrap());
        assert!(!backend(&bus, FakeHost::default()).status().unwrap().active);
    }

    #[test]
    fn status_reports_ssid_device_and_clients() {
        let bus = bus();
        backend_with(&bus, FakeHost::default(), Some("wlan1"), None)
            .start()
            .unwrap();
        let host = FakeHost {
            stations: HashMap::from([("wlan1", 3)]),
            ..Default::default()
        };
        let status = backend(&bus, host).status().unwrap();
        assert_eq!(
            status,
            HotspotStatus {
                active: true,
                ssid: Some("Demo".into()),
                transmitter: Some("wlan1".into()),
                clients: Some(3),
                max_clients: None
            }
        );
    }

    #[test]
    fn status_survives_netlink_errors() {
        let bus = bus();
        backend(&bus, FakeHost::default()).start().unwrap();
        assert_eq!(
            backend(&bus, FakeHost::default()).status().unwrap().clients,
            None
        );
    }

    #[test]
    fn forget_stops_and_deletes_the_saved_profile() {
        let bus = bus();
        backend(&bus, FakeHost::default()).start().unwrap();
        backend(&bus, FakeHost::default()).forget().unwrap();
        assert!(!backend(&bus, FakeHost::default()).status().unwrap().active);
        assert!(
            bus.0
                .borrow()
                .connections
                .values()
                .all(|s| id_of(s) != CONNECTION_NAME)
        );
    }

    #[test]
    fn install_driver_never_downloads_on_linux() {
        let bus = bus();
        let message = error(backend(&bus, FakeHost::default()).install_driver(false, &mut |_| {}));
        assert!(
            message.ends_with("nothing to download. usbmuxd missing"),
            "{message}"
        );
        let installed = FakeHost {
            iphone_installed: true,
            ..Default::default()
        };
        let note = backend(&bus, installed)
            .install_driver(false, &mut |_| {})
            .unwrap()
            .unwrap();
        assert!(note.contains("nothing to download"));
    }
}
