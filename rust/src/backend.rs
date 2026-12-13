//! Backend contract and selection for the current operating system.

use crate::config::HotspotSettings;
use crate::error::Result;
use crate::models::{DriverStatus, HotspotStatus, Source, Transmitter};

/// Operations available on every supported operating system.
pub trait HotspotBackend {
    fn list_transmitters(&self) -> Result<Vec<Transmitter>>;
    fn list_sources(&self) -> Result<Vec<Source>>;
    /// Start the hotspot; `false` when it was already on.
    fn start(&self) -> Result<bool>;
    /// Stop the hotspot; `false` when it was already off.
    fn stop(&self) -> Result<bool>;
    fn status(&self) -> Result<HotspotStatus>;
    /// Per kind of phone, whether what it needs to tether over USB is present.
    fn driver_statuses(&self) -> Result<Vec<DriverStatus>>;
    /// Install the iPhone driver where the OS needs one; an optional note (e.g. reboot).
    fn install_driver(&self, force: bool, progress: &mut dyn FnMut(&str))
    -> Result<Option<String>>;
    /// For `uninstall`: stop the hotspot and drop what the OS saved for it.
    fn forget(&self) -> Result<()> {
        self.stop().map(drop)
    }
}

/// Create the backend supported by the operating system this binary was built for.
pub fn get_backend(settings: HotspotSettings) -> Result<Box<dyn HotspotBackend>> {
    #[cfg(windows)]
    {
        use crate::platforms::windows::{WindowsHotspotBackend, winrt::WinRt};
        Ok(Box::new(WindowsHotspotBackend::new(settings, WinRt)))
    }
    #[cfg(target_os = "linux")]
    {
        use crate::platforms::linux::backend::RealHost;
        use crate::platforms::linux::{LinuxHotspotBackend, networkmanager::dbus::LazyZbus};
        Ok(Box::new(LinuxHotspotBackend::new(
            settings,
            LazyZbus::default(),
            RealHost,
        )))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = settings;
        Err(crate::error::Error::Hotspot(
            "Unsupported operating system. hotspot-share supports Windows and Linux.".to_owned(),
        ))
    }
}
