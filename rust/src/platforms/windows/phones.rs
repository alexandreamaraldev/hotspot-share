//! Recognize the phones plugged in over USB among the Windows network adapters.
//!
//! Windows calls their connection `Ethernet` or `Ethernet 2`, whatever the
//! phone. What gives them away is the adapter description, which comes from
//! the driver:
//!
//! * iPhone: Apple's driver creates "Apple Mobile Device Ethernet".
//! * Android: USB tethering is RNDIS, which Windows lists as "Remote NDIS based
//!   Internet Sharing Device", "Remote NDIS Compatible Device", "USB
//!   Ethernet/RNDIS Gadget" and the like.

use std::collections::HashMap;
use std::path::Path;

use super::backend::AdapterInfo;
use super::pnp::{self, Pnp};
use crate::models::{DriverStatus, Phone, PhoneKind};
use crate::usbmux::{self, Device};

/// Windows ships it in `%SystemRoot%\INF` since Windows 7.
pub const RNDIS_DRIVER: &str = "netrndis.inf";
pub const ANDROID_TIP: &str = "No Android phone found. Plug it in and turn on USB tethering \
                               (usually Settings > Network & internet > Hotspot & tethering).";

fn has_word(haystack: &str, word: &str) -> bool {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    haystack.match_indices(word).any(|(start, _)| {
        let before = haystack[..start].chars().next_back();
        let after = haystack[start + word.len()..].chars().next();
        !before.is_some_and(is_word) && !after.is_some_and(is_word)
    })
}

/// The kind of phone behind an adapter with this description; `None` for an ordinary adapter.
pub fn kind(adapter_description: &str) -> Option<PhoneKind> {
    let description = adapter_description.to_lowercase();
    if description.starts_with("apple mobile device") {
        Some(PhoneKind::IPhone)
    } else if has_word(&description, "rndis") || description.contains("remote ndis") {
        Some(PhoneKind::Android)
    } else {
        None
    }
}

/// The phone behind each adapter that is one, by adapter GUID.
///
/// `devices` (usbmuxd) is only asked when there is an iPhone adapter.
pub fn identify(
    adapters: &HashMap<String, AdapterInfo>,
    pnp: &dyn Pnp,
    devices: impl FnOnce() -> Vec<Device>,
) -> HashMap<String, Phone> {
    let kinds: HashMap<&String, PhoneKind> = adapters
        .iter()
        .filter_map(|(guid, info)| kind(&info.description).map(|kind| (guid, kind)))
        .collect();
    let iphones: HashMap<&String, &AdapterInfo> = kinds
        .iter()
        .filter(|(_, kind)| **kind == PhoneKind::IPhone)
        .map(|(guid, _)| (*guid, &adapters[*guid]))
        .collect();
    let mut names = iphone_names(&iphones, pnp, devices);

    kinds
        .into_iter()
        .map(|(guid, kind)| {
            let name = match kind {
                PhoneKind::IPhone => names.remove(guid),
                PhoneKind::Android => pnp::usb_product(pnp, &adapters[guid].id),
            };
            (guid.clone(), Phone { kind, name })
        })
        .collect()
}

/// Name of the iPhone behind each Apple adapter, by adapter GUID.
///
/// The adapter and the phone share the USB serial: Windows has it in the USB
/// device behind the adapter, usbmuxd reports it for every phone. A lone phone
/// with a lone adapter is paired even when the serial cannot be read; with
/// several, nothing is guessed.
fn iphone_names(
    adapters: &HashMap<&String, &AdapterInfo>,
    pnp: &dyn Pnp,
    devices: impl FnOnce() -> Vec<Device>,
) -> HashMap<String, String> {
    if adapters.is_empty() {
        return HashMap::new();
    }
    let devices = devices();
    let by_serial: HashMap<&str, &str> = devices
        .iter()
        .map(|device| (device.serial.as_str(), device.name.as_str()))
        .collect();

    let mut names: HashMap<String, String> = adapters
        .iter()
        .filter_map(|(guid, info)| {
            let serial = pnp::apple_usb_serial(pnp, &info.id)?;
            let name = by_serial.get(usbmux::normalize_serial(&serial).as_str())?;
            Some(((*guid).clone(), (*name).to_owned()))
        })
        .collect();
    if names.is_empty() && adapters.len() == 1 && devices.len() == 1 {
        let guid = adapters.keys().next().expect("one adapter");
        names.insert((*guid).clone(), devices[0].name.clone());
    }
    names
}

/// Android needs no download: Windows has an RNDIS driver, the phone just has to offer it.
pub fn android_status(
    adapters: &HashMap<String, AdapterInfo>,
    windows_dir: &Path,
    pnp: &dyn Pnp,
) -> DriverStatus {
    let inf = windows_dir.join("INF").join(RNDIS_DRIVER);
    let mut androids: Vec<&AdapterInfo> = adapters
        .values()
        .filter(|info| kind(&info.description) == Some(PhoneKind::Android))
        .collect();
    androids.sort_by(|a, b| a.name.cmp(&b.name));
    let connected: Vec<String> = androids
        .iter()
        .map(|info| {
            let product =
                pnp::usb_product(pnp, &info.id).unwrap_or_else(|| "Android phone".to_owned());
            format!("{product} connected as {}", info.name)
        })
        .collect();

    let installed = inf.exists();
    let mut hints = Vec::new();
    if !installed {
        hints.push(format!(
            "{RNDIS_DRIVER} is missing from Windows: run Windows Update or install your phone maker's USB driver."
        ));
    }
    if connected.is_empty() {
        hints.push(ANDROID_TIP.to_owned());
    }
    DriverStatus {
        installed,
        name: "RNDIS, built into Windows".to_owned(),
        version: None,
        hints,
        device: PhoneKind::Android,
        detail: (!connected.is_empty()).then(|| connected.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platforms::windows::pnp::tests::{FakePnp, PIXEL_COMPOSITE, PIXEL_RNDIS_INTERFACE};
    use std::fs;

    #[test]
    fn kind_from_the_adapter_description() {
        for (description, expected) in [
            ("Apple Mobile Device Ethernet", Some(PhoneKind::IPhone)),
            (
                "Remote NDIS based Internet Sharing Device",
                Some(PhoneKind::Android),
            ), // Windows' generic name
            ("Remote NDIS Compatible Device", Some(PhoneKind::Android)),
            (
                "SAMSUNG Mobile USB Remote NDIS Network Device",
                Some(PhoneKind::Android),
            ),
            ("USB Ethernet/RNDIS Gadget", Some(PhoneKind::Android)),
            ("Realtek PCIe GbE Family Controller", None),
            ("ASIX AX88179 USB 3.0 to Gigabit Ethernet Adapter", None),
            ("Microsoft Wi-Fi Direct Virtual Adapter", None),
            ("Realtek 8852BE Wireless LAN WiFi 6 PCI-E NIC", None),
            ("Bluetooth Device (Personal Area Network)", None),
            ("XRNDIS thing", None),
        ] {
            assert_eq!(kind(description), expected, "{description}");
        }
    }

    const APPLE: &str = "11111111-1111-1111-1111-111111111111";
    const PIXEL: &str = "22222222-2222-2222-2222-222222222222";
    const LAN: &str = "33333333-3333-3333-3333-333333333333";

    fn adapter(guid: &str, name: &str, description: &str) -> (String, AdapterInfo) {
        let info = AdapterInfo {
            id: format!("{{{}}}", guid.to_uppercase()),
            name: name.into(),
            description: description.into(),
            interface_type: 6,
            interface_index: 1,
            oper_status: 1,
        };
        (guid.into(), info)
    }

    fn adapters(which: &[&str]) -> HashMap<String, AdapterInfo> {
        [
            adapter(APPLE, "Ethernet", "Apple Mobile Device Ethernet"),
            adapter(
                PIXEL,
                "Ethernet 2",
                "Remote NDIS based Internet Sharing Device",
            ),
            adapter(LAN, "Ethernet 3", "Realtek PCIe GbE Family Controller"),
        ]
        .into_iter()
        .filter(|(guid, _)| which.contains(&guid.as_str()))
        .collect()
    }

    /// Every adapter reports `product`; Apple adapters sit on an iPhone with serial ABC.
    struct ByVendor(Option<&'static str>);

    impl Pnp for ByVendor {
        fn instance_id(&self, adapter_id: &str) -> Option<String> {
            Some(if adapter_id.contains(&APPLE.to_uppercase()) {
                "USB\\VID_05AC&PID_12A8&MI_02\\9&1".into()
            } else {
                PIXEL_RNDIS_INTERFACE.into()
            })
        }
        fn parent_instance_id(&self, instance_id: &str) -> Option<String> {
            Some(if instance_id.contains("05AC") {
                "USB\\VID_05AC&PID_12A8\\ABC".into()
            } else {
                PIXEL_COMPOSITE.into()
            })
        }
        fn bus_reported_description(&self, _: &str) -> Option<String> {
            self.0.map(Into::into)
        }
    }

    fn device(serial: &str, name: &str) -> Device {
        Device {
            serial: serial.into(),
            name: name.into(),
        }
    }

    #[test]
    fn identify_names_each_phone() {
        let found = identify(
            &adapters(&[APPLE, PIXEL, LAN]),
            &ByVendor(Some("Pixel 6")),
            || vec![device("ABC", "Alice's iPhone")],
        );
        assert_eq!(
            found,
            HashMap::from([
                (
                    APPLE.into(),
                    Phone {
                        kind: PhoneKind::IPhone,
                        name: Some("Alice's iPhone".into())
                    }
                ),
                (
                    PIXEL.into(),
                    Phone {
                        kind: PhoneKind::Android,
                        name: Some("Pixel 6".into())
                    }
                ),
            ])
        );
    }

    #[test]
    fn identify_does_not_ask_usbmuxd_without_an_iphone() {
        let found = identify(&adapters(&[PIXEL, LAN]), &ByVendor(Some("Pixel 6")), || {
            panic!("no iPhone here")
        });
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn unmatched_serials_leave_the_name_out_with_several_phones() {
        let found = identify(&adapters(&[APPLE]), &ByVendor(None), || {
            vec![device("OTHER1", "Alice"), device("OTHER2", "Bob")]
        });
        assert_eq!(found[APPLE].name, None);
    }

    #[test]
    fn lone_phone_is_paired_even_without_a_readable_serial() {
        let no_usb = FakePnp {
            instance: None,
            parent: None,
            product: None,
        };
        let found = identify(&adapters(&[APPLE]), &no_usb, || {
            vec![device("OTHER", "Alice")]
        });
        assert_eq!(found[APPLE].name.as_deref(), Some("Alice"));
    }

    #[test]
    fn android_without_a_product_name_is_still_labelled() {
        let found = identify(&adapters(&[PIXEL]), &ByVendor(None), Vec::new);
        assert_eq!(
            found[PIXEL],
            Phone {
                kind: PhoneKind::Android,
                name: None
            }
        );
    }

    /// A scratch `%SystemRoot%`, removed on drop.
    struct WindowsDir(std::path::PathBuf);

    impl WindowsDir {
        fn new(tag: &str, rndis: bool) -> Self {
            let root = std::env::temp_dir()
                .join(format!("hotspot-share-test-{}-{tag}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("INF")).unwrap();
            if rndis {
                fs::write(root.join("INF").join(RNDIS_DRIVER), "").unwrap();
            }
            WindowsDir(root)
        }
    }

    impl Drop for WindowsDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn android_status_lists_the_connected_phone() {
        let dir = WindowsDir::new("listed", true);
        let status = android_status(
            &adapters(&[APPLE, PIXEL, LAN]),
            &dir.0,
            &ByVendor(Some("Pixel 6")),
        );
        assert_eq!(
            (status.device, status.installed, status.hints.len()),
            (PhoneKind::Android, true, 0)
        );
        assert_eq!(
            status.detail.as_deref(),
            Some("Pixel 6 connected as Ethernet 2")
        );
    }

    #[test]
    fn android_status_tells_how_to_plug_the_phone() {
        let dir = WindowsDir::new("plug", true);
        let status = android_status(&adapters(&[LAN]), &dir.0, &ByVendor(None));
        assert!(status.installed && status.detail.is_none());
        assert!(status.hints[0].contains("turn on USB tethering"));
    }

    #[test]
    fn android_status_when_windows_lacks_rndis() {
        let dir = WindowsDir::new("missing", false);
        let status = android_status(&HashMap::new(), &dir.0, &ByVendor(None));
        assert!(!status.installed);
        assert!(status.hints[0].contains("netrndis.inf is missing"));
    }
}
