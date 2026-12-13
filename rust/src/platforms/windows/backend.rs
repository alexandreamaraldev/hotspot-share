//! Windows Mobile Hotspot logic, independent of WinRT so it can be tested anywhere.
//!
//! [`Os`] is what the logic needs from Windows; `winrt.rs` implements it with
//! the real APIs and the tests below with fakes.

use std::collections::HashMap;

use crate::backend::HotspotBackend;
use crate::config::HotspotSettings;
use crate::error::{Error, Result, quote};
use crate::models::{DriverStatus, HotspotStatus, Phone, PhoneKind, Source, Transmitter};
use crate::selection::{Candidate, find_one, fold};

/// What iphlpapi knows about a network adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub interface_type: u32,
    pub interface_index: u32,
    pub oper_status: u32,
}

/// A WinRT ConnectionProfile reduced to what selection needs, plus the object itself.
pub struct Profile<P> {
    pub name: String,
    /// Canonical GUID of the bound adapter; `None` for stale profiles.
    pub adapter_id: Option<String>,
    pub internet: bool,
    pub native: P,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TetheringState {
    Unknown,
    On,
    Off,
    InTransition,
}

/// `NetworkOperatorTetheringOperationResult`: a `TetheringOperationStatus` code and a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationResult {
    pub status: i32,
    pub message: String,
}

pub const CAPABILITY_ENABLED: i32 = 0;
pub const STATUS_SUCCESS: i32 = 0;

/// `TetheringCapability` names, spelled like the Python build prints them.
pub fn capability_name(value: i32) -> String {
    const NAMES: [&str; 8] = [
        "ENABLED",
        "DISABLED_BY_GROUP_POLICY",
        "DISABLED_BY_HARDWARE_LIMITATION",
        "DISABLED_BY_OPERATOR",
        "DISABLED_BY_SKU",
        "DISABLED_BY_REQUIRED_APP_NOT_INSTALLED",
        "DISABLED_DUE_TO_UNKNOWN_CAUSE",
        "DISABLED_BY_SYSTEM_CAPABILITY",
    ];
    enum_name(&NAMES, value)
}

/// `TetheringOperationStatus` names, spelled like the Python build prints them.
pub fn status_name(value: i32) -> String {
    const NAMES: [&str; 12] = [
        "SUCCESS",
        "UNKNOWN",
        "MOBILE_BROADBAND_DEVICE_OFF",
        "WI_FI_DEVICE_OFF",
        "ENTITLEMENT_CHECK_TIMEOUT",
        "ENTITLEMENT_CHECK_FAILURE",
        "OPERATION_IN_PROGRESS",
        "BLUETOOTH_DEVICE_OFF",
        "NETWORK_LIMITED_CONNECTIVITY",
        "ALREADY_ON",
        "RADIO_RESTRICTION",
        "BAND_INTERFERENCE",
    ];
    enum_name(&NAMES, value)
}

fn enum_name(names: &[&str], value: i32) -> String {
    usize::try_from(value)
        .ok()
        .and_then(|index| names.get(index))
        .map_or_else(|| value.to_string(), |name| (*name).to_owned())
}

/// A `NetworkOperatorTetheringManager`.
pub trait Manager {
    fn state(&self) -> Result<TetheringState>;
    /// Set SSID and passphrase on the 2.4 GHz band.
    fn configure(&self, ssid: &str, passphrase: &str) -> Result<()>;
    fn start(&self) -> Result<OperationResult>;
    fn stop(&self) -> Result<OperationResult>;
    fn ssid(&self) -> Result<String>;
    fn client_count(&self) -> Result<u32>;
    fn max_client_count(&self) -> Result<u32>;
}

/// The Windows APIs the backend uses.
pub trait Os {
    type Wifi;
    type Profile;
    type Manager: Manager;

    /// iphlpapi adapters by canonical GUID.
    fn adapters(&self) -> Result<HashMap<String, AdapterInfo>>;
    /// Wi-Fi adapters as (canonical GUID, the adapter's NetworkAdapter).
    fn wifi_adapters(&self) -> Result<Vec<(String, Self::Wifi)>>;
    fn profiles(&self) -> Result<Vec<Profile<Self::Profile>>>;
    /// (profile name, adapter GUID) of the profile Windows uses for internet access.
    fn internet_profile(&self) -> Result<Option<(String, String)>>;
    /// Phones plugged in over USB, by adapter GUID.
    fn phones(&self, adapters: &HashMap<String, AdapterInfo>) -> Result<HashMap<String, Phone>>;
    /// Apple Mobile Device Support with its drivers, `None` when missing.
    fn iphone_driver_version(&self) -> Result<Option<String>>;
    fn android_status(&self, adapters: &HashMap<String, AdapterInfo>) -> DriverStatus;
    fn install_iphone_driver(
        &self,
        force: bool,
        progress: &mut dyn FnMut(&str),
    ) -> Result<Option<String>>;
    fn capability(&self, profile: &Self::Profile) -> Result<i32>;
    fn manager(&self, profile: &Self::Profile, wifi: &Self::Wifi) -> Result<Self::Manager>;
}

/// A platform-neutral model paired with the native object it describes.
struct Pick<M, N> {
    model: M,
    native: N,
}

impl<N> Candidate for Pick<Source, N> {
    fn keys(&self) -> Vec<&str> {
        vec![&self.model.name, &self.model.adapter, &self.model.id]
    }
    fn label(&self) -> String {
        format!("{} ({})", self.model.name, self.model.adapter)
    }
}

impl<N> Candidate for Pick<Transmitter, N> {
    fn keys(&self) -> Vec<&str> {
        vec![&self.model.name, &self.model.description, &self.model.id]
    }
    fn label(&self) -> String {
        self.model.name.clone()
    }
}

/// `source` selects the ConnectionProfile, `interface` the target Wi-Fi adapter.
pub struct WindowsHotspotBackend<O: Os> {
    settings: HotspotSettings,
    os: O,
}

impl<O: Os> WindowsHotspotBackend<O> {
    pub fn new(settings: HotspotSettings, os: O) -> Self {
        Self { settings, os }
    }

    fn transmitters(&self) -> Result<Vec<Pick<Transmitter, O::Wifi>>> {
        let names = self.os.adapters()?;
        Ok(self
            .os
            .wifi_adapters()?
            .into_iter()
            .map(|(guid, native)| {
                let info = names.get(&guid);
                let model = Transmitter {
                    name: info.map_or_else(|| guid.clone(), |info| info.name.clone()),
                    description: info
                        .map(|info| info.description.clone())
                        .unwrap_or_default(),
                    id: guid,
                };
                Pick { model, native }
            })
            .collect())
    }

    fn sources(&self) -> Result<Vec<Pick<Source, O::Profile>>> {
        let names = self.os.adapters()?;
        let primary = self.os.internet_profile()?;
        let phones = self.os.phones(&names)?;

        let mut candidates = Vec::new();
        for profile in self.os.profiles()? {
            let Some(guid) = profile.adapter_id else {
                continue;
            }; // stale profile without a bound adapter
            let is_primary = primary
                .as_ref()
                .is_some_and(|(name, id)| *name == profile.name && *id == guid);
            let model = Source {
                adapter: names
                    .get(&guid)
                    .map_or_else(|| guid.clone(), |info| info.name.clone()),
                phone: phones.get(&guid).cloned(),
                name: profile.name,
                id: guid,
                connected: profile.internet,
                primary: is_primary,
            };
            candidates.push(Pick {
                model,
                native: profile.native,
            });
        }
        Ok(candidates)
    }

    /// Resolve the ConnectionProfile the tethering manager is built from.
    ///
    /// `strict` (`start`) requires the configured source to exist and have
    /// internet. `stop`/`status` only need *a* bound profile, so they fall back
    /// to the internet profile or any profile: unplugging the source must not
    /// prevent turning the hotspot off.
    fn select_source(&self, strict: bool) -> Result<Pick<Source, O::Profile>> {
        let mut candidates = self.sources()?;
        if let Some(query) = self.settings.source.as_deref() {
            let found = match select_by_phone_name(&candidates, query) {
                Ok(Some(index)) => Ok(index),
                Ok(None) => {
                    find_one(&candidates, query, "Source").map(|c| index_of(&candidates, c))
                }
                Err(error) => Err(error),
            };
            match found {
                Ok(index) => {
                    let selected = candidates.swap_remove(index);
                    if strict && !selected.model.connected {
                        return Err(Error::Hotspot(format!(
                            "Source {} has no internet access.",
                            quote(&selected.model.name)
                        )));
                    }
                    return Ok(selected);
                }
                Err(error) if strict => return Err(error),
                Err(_) => {}
            }
        }

        let index = candidates
            .iter()
            .position(|c| c.model.primary)
            .or_else(|| (!strict && !candidates.is_empty()).then_some(0));
        if let Some(index) = index {
            return Ok(candidates.swap_remove(index));
        }
        let mut message =
            "No internet connection found to share. Pass --source. Phone over USB? Turn on USB \
                           tethering (Android) or Personal Hotspot (iPhone)."
                .to_owned();
        if self.os.iphone_driver_version()?.is_none() {
            message.push_str(" iPhone driver missing: run hotspot-share driver --install.");
        }
        Err(Error::Hotspot(message))
    }

    fn select_transmitter(&self) -> Result<Pick<Transmitter, O::Wifi>> {
        let mut candidates = self.transmitters()?;
        if candidates.is_empty() {
            return Err(Error::Hotspot("No Wi-Fi adapters found.".to_owned()));
        }
        let index = match self.settings.interface.as_deref() {
            None => 0,
            Some(query) => index_of(&candidates, find_one(&candidates, query, "Wi-Fi adapter")?),
        };
        Ok(candidates.swap_remove(index))
    }

    fn manager(&self, strict: bool) -> Result<(O::Manager, Transmitter)> {
        let source = self.select_source(strict)?;
        let transmitter = self.select_transmitter()?;
        if strict {
            let capability = self.os.capability(&source.native)?;
            if capability != CAPABILITY_ENABLED {
                return Err(Error::Hotspot(format!(
                    "Mobile Hotspot is unavailable for {}: {}",
                    quote(&source.model.name),
                    capability_name(capability)
                )));
            }
        }
        let manager = self.os.manager(&source.native, &transmitter.native)?;
        Ok((manager, transmitter.model))
    }
}

impl<O: Os> HotspotBackend for WindowsHotspotBackend<O> {
    fn list_transmitters(&self) -> Result<Vec<Transmitter>> {
        Ok(self.transmitters()?.into_iter().map(|c| c.model).collect())
    }

    fn list_sources(&self) -> Result<Vec<Source>> {
        Ok(self.sources()?.into_iter().map(|c| c.model).collect())
    }

    fn start(&self) -> Result<bool> {
        let (manager, _) = self.manager(true)?;
        if manager.state()? == TetheringState::On {
            return Ok(false);
        }
        manager.configure(
            self.settings.ssid.as_deref().unwrap_or_default(),
            self.settings.password.as_deref().unwrap_or_default(),
        )?;
        check(manager.start()?, "start")?;
        Ok(true)
    }

    fn stop(&self) -> Result<bool> {
        let (manager, _) = self.manager(false)?;
        if manager.state()? == TetheringState::Off {
            return Ok(false);
        }
        check(manager.stop()?, "stop")?;
        Ok(true)
    }

    fn status(&self) -> Result<HotspotStatus> {
        let (manager, transmitter) = self.manager(false)?;
        if manager.state()? != TetheringState::On {
            return Ok(HotspotStatus::default());
        }
        Ok(HotspotStatus {
            active: true,
            ssid: Some(manager.ssid()?),
            transmitter: Some(transmitter.name),
            clients: Some(manager.client_count()?),
            max_clients: Some(manager.max_client_count()?),
        })
    }

    fn driver_statuses(&self) -> Result<Vec<DriverStatus>> {
        let version = self.os.iphone_driver_version()?;
        let iphone = DriverStatus {
            installed: version.is_some(),
            name: super::iphone::DRIVER_NAME.to_owned(),
            hints: if version.is_some() {
                Vec::new()
            } else {
                vec!["Run: hotspot-share driver --install".to_owned()]
            },
            version,
            device: PhoneKind::IPhone,
            detail: None,
        };
        Ok(vec![iphone, self.os.android_status(&self.os.adapters()?)])
    }

    fn install_driver(
        &self,
        force: bool,
        progress: &mut dyn FnMut(&str),
    ) -> Result<Option<String>> {
        self.os.install_iphone_driver(force, progress)
    }
}

fn index_of<T>(items: &[T], item: &T) -> usize {
    items
        .iter()
        .position(|candidate| std::ptr::eq(candidate, item))
        .expect("item comes from items")
}

/// The phone called `query`, preferred over a Wi-Fi profile that shares its name.
///
/// A phone's Personal Hotspot is named after the phone, so the saved Wi-Fi
/// profile and the USB connection often carry the same name; `list` shows that
/// name for the USB one, so that is the one asked for.
fn select_by_phone_name<N>(candidates: &[Pick<Source, N>], query: &str) -> Result<Option<usize>> {
    let wanted = fold(query);
    let matches: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            c.model
                .phone
                .as_ref()
                .and_then(|p| p.name.as_deref())
                .is_some_and(|n| fold(n) == wanted)
        })
        .map(|(index, _)| index)
        .collect();
    match matches.as_slice() {
        [] => Ok(None),
        [one] => Ok(Some(*one)),
        many => {
            let labels: Vec<String> = many
                .iter()
                .map(|&i| {
                    let model = &candidates[i].model;
                    let name = model
                        .phone
                        .as_ref()
                        .and_then(|p| p.name.as_deref())
                        .unwrap_or_default();
                    format!("{name} ({})", model.adapter)
                })
                .collect();
            Err(Error::Hotspot(format!(
                "Source {} is ambiguous: {}",
                quote(query),
                labels.join(", ")
            )))
        }
    }
}

fn check(result: OperationResult, action: &str) -> Result<()> {
    if result.status == STATUS_SUCCESS {
        return Ok(());
    }
    let message = format!(
        "Failed to {action} the hotspot: {} {}",
        status_name(result.status),
        result.message
    );
    Err(Error::Hotspot(message.trim().to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::PhoneKind;
    use std::cell::RefCell;
    use std::rc::Rc;

    const WIFI: &str = "0f32332e-bbf1-4224-a3a7-c3157f45de75";
    const WIFI2: &str = "11111111-2222-3333-4444-555555555555";
    const USB: &str = "c2e54dec-e50e-4ff9-8559-ed50176f8474";

    #[derive(Default)]
    struct ManagerState {
        state: Option<TetheringState>,
        configured: Option<(String, String)>,
        started: bool,
        stopped: bool,
        start_result: Option<OperationResult>,
        /// (profile name, wifi guid) the manager was created from.
        created_from: Option<(String, String)>,
    }

    #[derive(Clone)]
    struct FakeManager(Rc<RefCell<ManagerState>>);

    impl Manager for FakeManager {
        fn state(&self) -> Result<TetheringState> {
            Ok(self.0.borrow().state.unwrap_or(TetheringState::Off))
        }
        fn configure(&self, ssid: &str, passphrase: &str) -> Result<()> {
            self.0.borrow_mut().configured = Some((ssid.into(), passphrase.into()));
            Ok(())
        }
        fn start(&self) -> Result<OperationResult> {
            self.0.borrow_mut().started = true;
            Ok(self
                .0
                .borrow()
                .start_result
                .clone()
                .unwrap_or(OperationResult {
                    status: 0,
                    message: String::new(),
                }))
        }
        fn stop(&self) -> Result<OperationResult> {
            self.0.borrow_mut().stopped = true;
            Ok(OperationResult {
                status: 0,
                message: String::new(),
            })
        }
        fn ssid(&self) -> Result<String> {
            Ok("Demo".into())
        }
        fn client_count(&self) -> Result<u32> {
            Ok(2)
        }
        fn max_client_count(&self) -> Result<u32> {
            Ok(8)
        }
    }

    struct FakeOs {
        adapters: Result<HashMap<String, AdapterInfo>>,
        wifi: Vec<&'static str>,
        /// (name, adapter guid, internet)
        profiles: Vec<(&'static str, Option<&'static str>, bool)>,
        internet: Option<(&'static str, &'static str)>,
        phones: HashMap<String, Phone>,
        driver: Option<&'static str>,
        capability: i32,
        manager: FakeManager,
    }

    fn info(guid: &str, name: &str, description: &str) -> (String, AdapterInfo) {
        let info = AdapterInfo {
            id: format!("{{{}}}", guid.to_uppercase()),
            name: name.into(),
            description: description.into(),
            interface_type: 71,
            interface_index: 1,
            oper_status: 1,
        };
        (guid.to_owned(), info)
    }

    impl FakeOs {
        fn new() -> Self {
            FakeOs {
                adapters: Ok(HashMap::from([
                    info(WIFI, "Wi-Fi", "Intel AX201"),
                    info(WIFI2, "Wi-Fi 2", "Realtek USB"),
                    info(USB, "Ethernet 3", "Apple Mobile Device"),
                ])),
                wifi: vec![WIFI, WIFI2],
                profiles: vec![
                    ("Home", Some(WIFI), false),
                    ("iPhone", Some(USB), true),
                    ("Stale", None, false),
                ],
                internet: Some(("iPhone", USB)),
                phones: HashMap::new(),
                driver: Some("19.4.0.10"),
                capability: CAPABILITY_ENABLED,
                manager: FakeManager(Rc::default()),
            }
        }
    }

    impl Os for FakeOs {
        type Wifi = String;
        type Profile = String;
        type Manager = FakeManager;

        fn adapters(&self) -> Result<HashMap<String, AdapterInfo>> {
            self.adapters.clone()
        }
        fn wifi_adapters(&self) -> Result<Vec<(String, String)>> {
            Ok(self
                .wifi
                .iter()
                .map(|g| (g.to_string(), g.to_string()))
                .collect())
        }
        fn profiles(&self) -> Result<Vec<Profile<String>>> {
            Ok(self
                .profiles
                .iter()
                .map(|&(name, guid, internet)| Profile {
                    name: name.into(),
                    adapter_id: guid.map(Into::into),
                    internet,
                    native: name.into(),
                })
                .collect())
        }
        fn internet_profile(&self) -> Result<Option<(String, String)>> {
            Ok(self.internet.map(|(n, g)| (n.into(), g.into())))
        }
        fn phones(&self, _: &HashMap<String, AdapterInfo>) -> Result<HashMap<String, Phone>> {
            Ok(self.phones.clone())
        }
        fn iphone_driver_version(&self) -> Result<Option<String>> {
            Ok(self.driver.map(Into::into))
        }
        fn android_status(&self, adapters: &HashMap<String, AdapterInfo>) -> DriverStatus {
            DriverStatus {
                installed: true,
                name: "RNDIS".into(),
                version: None,
                hints: Vec::new(),
                device: PhoneKind::Android,
                detail: Some(format!("{} adapters", adapters.len())),
            }
        }
        fn install_iphone_driver(
            &self,
            force: bool,
            progress: &mut dyn FnMut(&str),
        ) -> Result<Option<String>> {
            progress("downloading");
            Ok(force.then(|| "forced".to_owned()))
        }
        fn capability(&self, _: &String) -> Result<i32> {
            Ok(self.capability)
        }
        fn manager(&self, profile: &String, wifi: &String) -> Result<FakeManager> {
            self.manager.0.borrow_mut().created_from = Some((profile.clone(), wifi.clone()));
            Ok(self.manager.clone())
        }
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
        os: FakeOs,
        interface: Option<&str>,
        source: Option<&str>,
    ) -> WindowsHotspotBackend<FakeOs> {
        WindowsHotspotBackend::new(settings(interface, source), os)
    }

    fn selected(backend: &WindowsHotspotBackend<FakeOs>) -> (String, String) {
        backend
            .os
            .manager
            .0
            .borrow()
            .created_from
            .clone()
            .expect("manager was created")
    }

    fn set_state(os: &FakeOs, state: TetheringState) {
        os.manager.0.borrow_mut().state = Some(state);
    }

    fn error(result: Result<impl std::fmt::Debug>) -> String {
        result.expect_err("expected an error").to_string()
    }

    #[test]
    fn list_transmitters_uses_friendly_names() {
        let names: Vec<_> = backend(FakeOs::new(), None, None)
            .list_transmitters()
            .unwrap()
            .into_iter()
            .map(|t| (t.name, t.description))
            .collect();
        assert_eq!(
            names,
            [
                ("Wi-Fi".into(), "Intel AX201".into()),
                ("Wi-Fi 2".into(), "Realtek USB".into())
            ]
        );
    }

    #[test]
    fn unknown_wifi_adapter_falls_back_to_its_guid() {
        let mut os = FakeOs::new();
        os.adapters = Ok(HashMap::new());
        let transmitters = backend(os, None, None).list_transmitters().unwrap();
        assert_eq!(
            (
                transmitters[0].name.as_str(),
                transmitters[0].description.as_str()
            ),
            (WIFI, "")
        );
    }

    #[test]
    fn list_sources_skips_unbound_profiles() {
        let sources = backend(FakeOs::new(), None, None).list_sources().unwrap();
        let summary: Vec<_> = sources
            .iter()
            .map(|s| (s.name.as_str(), s.adapter.as_str(), s.connected, s.primary))
            .collect();
        assert_eq!(
            summary,
            [
                ("Home", "Wi-Fi", false, false),
                ("iPhone", "Ethernet 3", true, true)
            ]
        );
    }

    #[test]
    fn defaults_to_internet_profile_and_first_adapter() {
        let b = backend(FakeOs::new(), None, None);
        assert!(b.start().unwrap());
        assert_eq!(selected(&b), ("iPhone".into(), WIFI.into()));
        assert_eq!(
            b.os.manager.0.borrow().configured,
            Some(("Demo".into(), "password".into()))
        );
        assert!(b.os.manager.0.borrow().started);
    }

    #[test]
    fn transmitter_selection() {
        let braced = format!("{{{}}}", WIFI2.to_uppercase());
        for interface in ["wi-fi 2", "realtek usb", braced.as_str()] {
            let b = backend(FakeOs::new(), Some(interface), None);
            b.start().unwrap();
            assert_eq!(selected(&b).1, WIFI2, "{interface}");
        }
    }

    #[test]
    fn source_selection() {
        for source in ["iphone", "Ethernet 3", USB] {
            let b = backend(FakeOs::new(), Some("Wi-Fi 2"), Some(source));
            b.start().unwrap();
            assert_eq!(selected(&b), ("iPhone".into(), WIFI2.into()), "{source}");
        }
    }

    fn with_phone(mut os: FakeOs, name: &str) -> FakeOs {
        os.phones.insert(
            USB.into(),
            Phone {
                kind: PhoneKind::IPhone,
                name: Some(name.into()),
            },
        );
        os
    }

    #[test]
    fn source_can_be_chosen_by_the_phone_name() {
        let mut os = with_phone(FakeOs::new(), "Alice");
        os.profiles.push(("Alice", Some(WIFI), false)); // its own Wi-Fi hotspot
        let b = backend(os, None, Some("alice"));
        b.start().unwrap();
        assert_eq!(selected(&b), ("iPhone".into(), WIFI.into())); // the USB connection, not the Wi-Fi profile
    }

    #[test]
    fn two_phones_with_the_same_name_are_ambiguous() {
        const USB2: &str = "99999999-8888-7777-6666-555555555555";
        let mut os = with_phone(FakeOs::new(), "Alice");
        os.profiles.push(("iPhone 2", Some(USB2), true));
        os.phones.insert(
            USB2.into(),
            Phone {
                kind: PhoneKind::IPhone,
                name: Some("Alice".into()),
            },
        );
        let message = error(backend(os, None, Some("Alice")).start());
        assert_eq!(
            message,
            "Source 'Alice' is ambiguous: Alice (Ethernet 3), Alice (99999999-8888-7777-6666-555555555555)"
        );
    }

    #[test]
    fn source_by_connection_name_still_works_with_a_phone() {
        let b = backend(with_phone(FakeOs::new(), "Alice"), None, Some("Ethernet 3"));
        b.start().unwrap();
        assert_eq!(selected(&b), ("iPhone".into(), WIFI.into()));
    }

    #[test]
    fn disconnected_source_is_rejected() {
        assert_eq!(
            error(backend(FakeOs::new(), None, Some("home")).start()),
            "Source 'Home' has no internet access."
        );
    }

    #[test]
    fn unknown_adapter_lists_candidates() {
        assert!(
            error(backend(FakeOs::new(), Some("nope"), None).start())
                .ends_with("Available: Wi-Fi, Wi-Fi 2")
        );
    }

    #[test]
    fn no_internet_profile() {
        let mut os = FakeOs::new();
        os.internet = None;
        assert!(
            error(backend(os, None, None).start())
                .starts_with("No internet connection found to share.")
        );
    }

    #[test]
    fn no_wifi_adapters() {
        let mut os = FakeOs::new();
        os.wifi.clear();
        assert_eq!(
            error(backend(os, None, None).start()),
            "No Wi-Fi adapters found."
        );
    }

    #[test]
    fn tethering_capability_is_checked() {
        let mut os = FakeOs::new();
        os.capability = 1;
        assert_eq!(
            error(backend(os, None, None).start()),
            "Mobile Hotspot is unavailable for 'iPhone': DISABLED_BY_GROUP_POLICY"
        );
    }

    #[test]
    fn start_is_idempotent() {
        let os = FakeOs::new();
        set_state(&os, TetheringState::On);
        let b = backend(os, None, None);
        assert!(!b.start().unwrap());
        assert!(!b.os.manager.0.borrow().started);
    }

    #[test]
    fn start_failure_reports_status_name() {
        let os = FakeOs::new();
        os.manager.0.borrow_mut().start_result = Some(OperationResult {
            status: 3,
            message: "radio off".into(),
        });
        assert_eq!(
            error(backend(os, None, None).start()),
            "Failed to start the hotspot: WI_FI_DEVICE_OFF radio off"
        );
    }

    #[test]
    fn failure_without_message_is_trimmed() {
        let os = FakeOs::new();
        os.manager.0.borrow_mut().start_result = Some(OperationResult {
            status: 42,
            message: String::new(),
        });
        assert_eq!(
            error(backend(os, None, None).start()),
            "Failed to start the hotspot: 42"
        );
    }

    #[test]
    fn stop() {
        assert!(!backend(FakeOs::new(), None, None).stop().unwrap());
        let os = FakeOs::new();
        set_state(&os, TetheringState::On);
        let b = backend(os, None, None);
        assert!(b.stop().unwrap());
        assert!(b.os.manager.0.borrow().stopped);
    }

    #[test]
    fn status() {
        assert_eq!(
            backend(FakeOs::new(), None, None).status().unwrap(),
            HotspotStatus::default()
        );
        let os = FakeOs::new();
        set_state(&os, TetheringState::On);
        assert_eq!(
            backend(os, None, None).status().unwrap(),
            HotspotStatus {
                active: true,
                ssid: Some("Demo".into()),
                transmitter: Some("Wi-Fi".into()),
                clients: Some(2),
                max_clients: Some(8),
            }
        );
    }

    #[test]
    fn adapter_errors_propagate() {
        let mut os = FakeOs::new();
        os.adapters = Err(Error::Hotspot("GetAdaptersAddresses failed: bad".into()));
        assert!(error(backend(os, None, None).list_sources()).contains("GetAdaptersAddresses"));
    }

    #[test]
    fn stop_works_after_source_loses_internet() {
        let mut os = FakeOs::new();
        set_state(&os, TetheringState::On);
        os.capability = 6;
        let b = backend(os, None, Some("home"));
        assert!(b.stop().unwrap());
        assert_eq!(selected(&b).0, "Home");
    }

    #[test]
    fn stop_and_status_fall_back_when_source_is_gone() {
        for check_status in [true, false] {
            let mut os = FakeOs::new();
            set_state(&os, TetheringState::On);
            os.internet = None;
            let b = backend(os, None, Some("unplugged iphone"));
            if check_status {
                assert!(b.status().unwrap().active);
            } else {
                assert!(b.stop().unwrap());
            }
            assert_eq!(selected(&b).0, "Home");
        }
    }

    #[test]
    fn start_still_rejects_missing_source() {
        assert!(
            error(backend(FakeOs::new(), None, Some("unplugged iphone")).start())
                .contains("not found")
        );
    }

    #[test]
    fn no_internet_error_hints_at_driver() {
        for (driver, hinted) in [(None, true), (Some("19.4.0.10"), false)] {
            let mut os = FakeOs::new();
            os.internet = None;
            os.driver = driver;
            let message = error(backend(os, None, None).start());
            assert_eq!(message.contains("driver --install"), hinted, "{message}");
            assert!(message.contains("USB tethering (Android)"));
        }
    }

    #[test]
    fn driver_statuses() {
        let mut os = FakeOs::new();
        os.driver = None;
        let statuses = backend(os, None, None).driver_statuses().unwrap();
        assert_eq!(
            (
                statuses[0].device,
                statuses[0].installed,
                statuses[0].hints.clone()
            ),
            (
                PhoneKind::IPhone,
                false,
                vec!["Run: hotspot-share driver --install".to_owned()]
            )
        );
        assert_eq!(
            (statuses[1].device, statuses[1].detail.as_deref()),
            (PhoneKind::Android, Some("3 adapters"))
        );
        let statuses = backend(FakeOs::new(), None, None)
            .driver_statuses()
            .unwrap();
        assert_eq!(statuses[0].version.as_deref(), Some("19.4.0.10"));
        assert!(statuses[0].hints.is_empty());
    }

    #[test]
    fn install_driver_forwards_force_and_progress() {
        let mut messages = Vec::new();
        let note = backend(FakeOs::new(), None, None)
            .install_driver(true, &mut |m| messages.push(m.to_owned()));
        assert_eq!(
            (note.unwrap().as_deref(), messages.as_slice()),
            (Some("forced"), ["downloading".to_owned()].as_slice())
        );
    }

    #[test]
    fn enum_names_fall_back_to_the_number() {
        assert_eq!(capability_name(7), "DISABLED_BY_SYSTEM_CAPABILITY");
        assert_eq!(status_name(11), "BAND_INTERFERENCE");
        assert_eq!(status_name(-1), "-1");
    }
}
