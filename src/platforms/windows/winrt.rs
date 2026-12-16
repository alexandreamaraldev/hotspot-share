//! [`Os`] on top of the Windows Runtime and iphlpapi.

use std::collections::HashMap;
use std::time::Duration;

use ::windows::Devices::WiFi::WiFiAdapter;
use ::windows::Networking::Connectivity::{
    ConnectionProfile, NetworkAdapter, NetworkConnectivityLevel, NetworkInformation,
};
use ::windows::Networking::NetworkOperators::{
    NetworkOperatorTetheringAccessPointConfiguration, NetworkOperatorTetheringManager,
    NetworkOperatorTetheringOperationResult, TetheringOperationalState, TetheringWiFiBand,
};
use ::windows::Win32::Foundation::ERROR_NOT_SUPPORTED;
use ::windows::core::{GUID, HSTRING};

use super::backend::{AdapterInfo, Manager, OperationResult, Os, Profile, TetheringState};
use super::pnp::Cfgmgr;
use super::{iphone, native, network, phones};
use crate::error::{Error, Result};
use crate::models::{DriverStatus, Phone};
use crate::selection::normalize_guid;
use crate::usbmux;

impl From<::windows::core::Error> for Error {
    fn from(error: ::windows::core::Error) -> Self {
        let message = format!("Windows API call failed: {error}");
        // What every tethering call returns while Windows restarts the adapter.
        if error.code() == ERROR_NOT_SUPPORTED.to_hresult() {
            Error::Busy(message)
        } else {
            Error::Hotspot(message)
        }
    }
}

/// The real Windows APIs.
pub struct WinRt;

fn guid(adapter: &NetworkAdapter) -> Result<String> {
    let id: GUID = adapter.NetworkAdapterId()?;
    normalize_guid(&format!("{id:?}"))
        .ok_or_else(|| Error::Hotspot(format!("Invalid adapter id {id:?}")))
}

/// The profile's bound adapter; `None` when WinRT returns a null adapter (stale profile).
fn bound_adapter(profile: &ConnectionProfile) -> Result<Option<String>> {
    match profile.NetworkAdapter() {
        Ok(adapter) => guid(&adapter).map(Some),
        Err(error) if error.code().is_ok() => Ok(None), // null object
        Err(error) => Err(error.into()),
    }
}

impl Os for WinRt {
    type Wifi = NetworkAdapter;
    type Profile = ConnectionProfile;
    type Manager = TetheringManager;

    fn adapters(&self) -> Result<HashMap<String, AdapterInfo>> {
        network::adapters_by_guid()
            .map_err(|error| Error::Hotspot(format!("GetAdaptersAddresses failed: {error}")))
    }

    fn wifi_adapters(&self) -> Result<Vec<(String, NetworkAdapter)>> {
        let mut adapters = Vec::new();
        for wifi in WiFiAdapter::FindAllAdaptersAsync()?.join()? {
            let adapter = wifi.NetworkAdapter()?;
            adapters.push((guid(&adapter)?, adapter));
        }
        Ok(adapters)
    }

    fn profiles(&self) -> Result<Vec<Profile<ConnectionProfile>>> {
        let mut profiles = Vec::new();
        for profile in NetworkInformation::GetConnectionProfiles()? {
            profiles.push(Profile {
                name: profile.ProfileName()?.to_string_lossy(),
                adapter_id: bound_adapter(&profile)?,
                internet: profile.GetNetworkConnectivityLevel()?
                    == NetworkConnectivityLevel::InternetAccess,
                native: profile,
            });
        }
        Ok(profiles)
    }

    fn internet_profile(&self) -> Result<Option<(String, String)>> {
        let profile = match NetworkInformation::GetInternetConnectionProfile() {
            Ok(profile) => profile,
            Err(error) if error.code().is_ok() => return Ok(None), // no internet profile
            Err(error) => return Err(error.into()),
        };
        Ok(bound_adapter(&profile)?.map(|guid| {
            (
                profile
                    .ProfileName()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default(),
                guid,
            )
        }))
    }

    fn phones(&self, adapters: &HashMap<String, AdapterInfo>) -> Result<HashMap<String, Phone>> {
        Ok(phones::identify(
            adapters,
            &Cfgmgr,
            usbmux::connected_devices,
        ))
    }

    fn iphone_driver_version(&self) -> Result<Option<String>> {
        native::installed_version()
    }

    fn android_status(&self, adapters: &HashMap<String, AdapterInfo>) -> DriverStatus {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        phones::android_status(adapters, std::path::Path::new(&root), &Cfgmgr)
    }

    fn install_iphone_driver(
        &self,
        force: bool,
        progress: &mut dyn FnMut(&str),
    ) -> Result<Option<String>> {
        iphone::install(force, progress, &native::NativeSteps)
    }

    fn capability(&self, profile: &ConnectionProfile) -> Result<i32> {
        Ok(
            NetworkOperatorTetheringManager::GetTetheringCapabilityFromConnectionProfile(profile)?
                .0,
        )
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }

    fn notify(&self, message: &str) {
        eprintln!("{message}");
    }

    fn manager(
        &self,
        profile: &ConnectionProfile,
        wifi: &NetworkAdapter,
    ) -> Result<TetheringManager> {
        Ok(TetheringManager(
            NetworkOperatorTetheringManager::CreateFromConnectionProfileWithTargetAdapter(
                profile, wifi,
            )?,
        ))
    }
}

pub struct TetheringManager(NetworkOperatorTetheringManager);

fn operation(result: NetworkOperatorTetheringOperationResult) -> Result<OperationResult> {
    Ok(OperationResult {
        status: result.Status()?.0,
        message: result
            .AdditionalErrorMessage()
            .map(|m| m.to_string_lossy())
            .unwrap_or_default(),
    })
}

impl Manager for TetheringManager {
    fn state(&self) -> Result<TetheringState> {
        Ok(match self.0.TetheringOperationalState()? {
            TetheringOperationalState::On => TetheringState::On,
            TetheringOperationalState::Off => TetheringState::Off,
            TetheringOperationalState::InTransition => TetheringState::InTransition,
            _ => TetheringState::Unknown,
        })
    }

    fn configure(&self, ssid: &str, passphrase: &str) -> Result<()> {
        let configuration = NetworkOperatorTetheringAccessPointConfiguration::new()?;
        configuration.SetSsid(&HSTRING::from(ssid))?;
        configuration.SetPassphrase(&HSTRING::from(passphrase))?;
        // 2.4 GHz generally offers the widest device compatibility.
        configuration.SetBand(TetheringWiFiBand::TwoPointFourGigahertz)?;
        self.0.ConfigureAccessPointAsync(&configuration)?.join()?;
        Ok(())
    }

    fn start(&self) -> Result<OperationResult> {
        operation(self.0.StartTetheringAsync()?.join()?)
    }

    fn stop(&self) -> Result<OperationResult> {
        operation(self.0.StopTetheringAsync()?.join()?)
    }

    fn ssid(&self) -> Result<String> {
        Ok(self
            .0
            .GetCurrentAccessPointConfiguration()?
            .Ssid()?
            .to_string_lossy())
    }

    fn client_count(&self) -> Result<u32> {
        Ok(self.0.ClientCount()?)
    }

    fn max_client_count(&self) -> Result<u32> {
        Ok(self.0.MaxClientCount()?)
    }
}
