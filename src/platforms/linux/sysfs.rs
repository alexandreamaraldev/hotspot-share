//! What the kernel and the filesystem say about phones: loaded modules, the
//! driver behind each network interface, and usbmuxd. `root` is `/` in real
//! use and a scratch directory in tests.

use std::fs;
use std::path::Path;

use crate::models::{DriverStatus, Phone, PhoneKind};
use crate::phones::clean_name;

pub const IPHONE_DRIVER_NAME: &str = "ipheth + usbmuxd";
pub const ANDROID_MODULE: &str = "rndis_host";
pub const ANDROID_TIP: &str = "No Android phone found. Plug it in and turn on USB tethering \
                               (usually Settings > Network & internet > Hotspot & tethering).";
const USBMUXD_PATHS: [&str; 2] = ["usr/sbin/usbmuxd", "usr/bin/usbmuxd"];

/// The running kernel's release, as `uname -r` prints it.
pub fn kernel_release(root: &Path) -> Option<String> {
    fs::read_to_string(root.join("proc/sys/kernel/osrelease"))
        .ok()
        .map(|release| release.trim().to_owned())
}

/// Is a kernel module loaded, built in, or installed for the running kernel?
pub fn module_available(name: &str, root: &Path, release: Option<&str>) -> bool {
    if root.join("sys/module").join(name).exists() {
        return true;
    }
    let Some(release) = release else { return false };
    let modules = root.join("lib/modules").join(release);
    let needle = format!("/{name}.ko");
    ["modules.builtin", "modules.dep"].iter().any(|index| {
        fs::read(modules.join(index))
            .is_ok_and(|data| String::from_utf8_lossy(&data).contains(&needle))
    })
}

/// `which usbmuxd`, or one of the usual install paths under `root`.
pub fn usbmuxd_available(root: &Path, path: Option<&std::ffi::OsStr>) -> bool {
    let on_path = path
        .is_some_and(|path| std::env::split_paths(path).any(|dir| dir.join("usbmuxd").is_file()));
    on_path
        || USBMUXD_PATHS
            .iter()
            .any(|candidate| root.join(candidate).exists())
}

/// iPhone USB tethering prerequisites: the in-kernel ipheth driver and usbmuxd.
///
/// Nothing is downloaded here: both ship with the kernel / distribution packages.
pub fn iphone_status(
    root: &Path,
    release: Option<&str>,
    path: Option<&std::ffi::OsStr>,
) -> DriverStatus {
    let mut hints = Vec::new();
    if !module_available("ipheth", root, release) {
        hints.push("ipheth kernel module missing: install your distribution's extra kernel modules package.".to_owned());
    }
    if !usbmuxd_available(root, path) {
        hints.push(
            "usbmuxd missing: install it (apt/dnf/pacman install usbmuxd), then trust the computer on the iPhone."
                .to_owned(),
        );
    }
    DriverStatus {
        installed: hints.is_empty(),
        name: IPHONE_DRIVER_NAME.to_owned(),
        version: None,
        hints,
        device: PhoneKind::IPhone,
        detail: None,
    }
}

/// The USB serial number for an iPhone tethering over `interface`.
///
/// The serial lives one level above the USB interface device in sysfs
/// (`device/../serial`). It matches the `SerialNumber` that usbmuxd reports,
/// so the two can be joined to look up the phone's real name.
pub fn iphone_serial(interface: &str, root: &Path) -> Option<String> {
    let device = root.join("sys/class/net").join(interface).join("device");
    let raw = fs::read_to_string(device.join("..").join("serial")).ok()?;
    let s = raw.trim();
    if s.is_empty() {
        None
    } else {
        Some(s.to_owned())
    }
}

/// The phone behind network `interface`, `None` for any other device.
///
/// The kernel binds each kind of phone to its own network driver: `ipheth` for
/// an iPhone, `rndis_host` for Android's USB tethering. `device/uevent` names
/// the driver and the USB device's `product` file holds the name it reports.
/// The iPhone's real name is not available here; callers that have usbmuxd
/// devices can join on [`iphone_serial`] to fill it in.
pub fn identify(interface: &str, root: &Path) -> Option<Phone> {
    let device = root.join("sys/class/net").join(interface).join("device");
    let uevent = fs::read(device.join("uevent")).ok()?;
    let uevent = String::from_utf8_lossy(&uevent);
    let driver = uevent
        .lines()
        .find_map(|line| line.strip_prefix("DRIVER="))?;
    let kind = match driver {
        "ipheth" => PhoneKind::IPhone,
        "rndis_host" => PhoneKind::Android,
        _ => return None,
    };
    let name = match kind {
        PhoneKind::Android => fs::read(device.join("..").join("product"))
            .ok()
            .and_then(|product| clean_name(&String::from_utf8_lossy(&product))),
        // Name is read separately via iphone_serial + usbmuxd.
        PhoneKind::IPhone => None,
    };
    Some(Phone { kind, name })
}

/// `(interface, phone)` for every phone currently plugged in.
pub fn connected(root: &Path) -> Vec<(String, Phone)> {
    let Ok(entries) = fs::read_dir(root.join("sys/class/net")) else {
        return Vec::new();
    };
    let mut interfaces: Vec<String> = entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .collect();
    interfaces.sort();
    interfaces
        .into_iter()
        .filter_map(|name| identify(&name, root).map(|phone| (name, phone)))
        .collect()
}

/// Android needs no download: the kernel ships `rndis_host`.
pub fn android_status(root: &Path, release: Option<&str>) -> DriverStatus {
    let present = module_available(ANDROID_MODULE, root, release);
    let plugged: Vec<String> = connected(root)
        .into_iter()
        .filter(|(_, phone)| phone.kind == PhoneKind::Android)
        .map(|(interface, phone)| {
            format!(
                "{} connected as {interface}",
                phone.name.as_deref().unwrap_or("Android phone")
            )
        })
        .collect();
    let mut hints = Vec::new();
    if !present {
        hints.push(format!(
            "{ANDROID_MODULE} kernel module missing: install your distribution's extra kernel modules package."
        ));
    }
    if plugged.is_empty() {
        hints.push(ANDROID_TIP.to_owned());
    }
    DriverStatus {
        installed: present,
        name: ANDROID_MODULE.to_owned(),
        version: None,
        hints,
        device: PhoneKind::Android,
        detail: (!plugged.is_empty()).then(|| plugged.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const RELEASE: &str = "6.8.0-test";

    /// A scratch root filesystem, removed on drop.
    struct Root(PathBuf);

    impl Root {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir()
                .join(format!("hotspot-share-sysfs-{}-{tag}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Root(root)
        }

        fn write(&self, path: &str, contents: &str) -> &Self {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
            self
        }

        fn modules(&self, dep: &str, builtin: &str) -> &Self {
            self.write(&format!("lib/modules/{RELEASE}/modules.dep"), dep)
                .write(&format!("lib/modules/{RELEASE}/modules.builtin"), builtin)
        }

        /// `/sys/class/net/<if>/device` is the USB interface; `device/../product` the USB device's.
        fn interface(&self, interface: &str, driver: Option<&str>, product: Option<&str>) -> &Self {
            fs::create_dir_all(self.0.join(format!("sys/class/net/{interface}/device"))).unwrap();
            if let Some(driver) = driver {
                self.write(
                    &format!("sys/class/net/{interface}/device/uevent"),
                    &format!("DRIVER={driver}\nPRODUCT=18d1/4ee3/410\nINTERFACE=224/1/3\n"),
                );
            }
            if let Some(product) = product {
                self.write(
                    &format!("sys/class/net/{interface}/product"),
                    &format!("{product}\n"),
                );
            }
            self
        }

        fn iphone(&self) -> DriverStatus {
            iphone_status(&self.0, Some(RELEASE), None)
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn everything_present_via_loaded_module() {
        let root = Root::new("loaded");
        root.modules("", "");
        fs::create_dir_all(root.0.join("sys/module/ipheth")).unwrap();
        root.write("usr/sbin/usbmuxd", "");
        let status = root.iphone();
        assert!(status.installed && status.hints.is_empty());
    }

    #[test]
    fn module_found_in_modules_dep_or_builtin() {
        let root = Root::new("dep");
        root.modules(
            "kernel/drivers/net/usb/ipheth.ko.zst: kernel/drivers/net/mii.ko.zst\n",
            "",
        );
        assert!(module_available("ipheth", &root.0, Some(RELEASE)));
        let root = Root::new("builtin");
        root.modules("", "kernel/drivers/net/usb/ipheth.ko\n");
        assert!(module_available("ipheth", &root.0, Some(RELEASE)));
    }

    #[test]
    fn missing_pieces_produce_hints() {
        let root = Root::new("missing");
        root.modules("", "");
        let status = root.iphone();
        assert!(!status.installed);
        let first_words: Vec<&str> = status
            .hints
            .iter()
            .map(|hint| hint.split(' ').next().unwrap())
            .collect();
        assert_eq!(first_words, ["ipheth", "usbmuxd"]);
    }

    #[test]
    fn usbmuxd_on_path() {
        let root = Root::new("path");
        root.write("opt/bin/usbmuxd", "");
        let path = std::env::join_paths([root.0.join("opt/bin")]).unwrap();
        assert!(usbmuxd_available(&root.0.join("elsewhere"), Some(&path)));
    }

    #[test]
    fn missing_kernel_tree_is_not_an_error() {
        let root = Root::new("nokernel");
        assert!(!module_available("ipheth", &root.0, Some("nonexistent")));
        assert!(!module_available("ipheth", &root.0, None));
    }

    #[test]
    fn kernel_release_comes_from_proc() {
        let root = Root::new("proc");
        root.write("proc/sys/kernel/osrelease", "6.8.0-test\n");
        assert_eq!(kernel_release(&root.0).as_deref(), Some(RELEASE));
    }

    #[test]
    fn android_is_recognized_by_rndis_host_and_named_by_its_usb_product() {
        let root = Root::new("android");
        root.interface("usb0", Some("rndis_host"), Some("Pixel 6"));
        assert_eq!(
            identify("usb0", &root.0),
            Some(Phone {
                kind: PhoneKind::Android,
                name: Some("Pixel 6".into())
            })
        );
    }

    #[test]
    fn iphone_is_recognized_by_ipheth_without_a_name() {
        let root = Root::new("iphone");
        root.interface("eth1", Some("ipheth"), Some("iPhone"));
        assert_eq!(
            identify("eth1", &root.0),
            Some(Phone {
                kind: PhoneKind::IPhone,
                name: None
            })
        );
    }

    #[test]
    fn iphone_serial_is_read_from_sysfs() {
        let root = Root::new("serial");
        root.interface("eth1", Some("ipheth"), None)
            .write("sys/class/net/eth1/serial", "00008101-00012D542E28801E\n");
        assert_eq!(
            iphone_serial("eth1", &root.0).as_deref(),
            Some("00008101-00012D542E28801E")
        );
    }

    #[test]
    fn iphone_serial_missing_gives_none() {
        let root = Root::new("noserial");
        root.interface("eth1", Some("ipheth"), None);
        assert_eq!(iphone_serial("eth1", &root.0), None);
    }

    #[test]
    fn other_devices_are_not_phones() {
        let root = Root::new("other");
        root.interface("enp3s0", Some("r8169"), None)
            .interface("lo", None, None);
        assert_eq!(identify("enp3s0", &root.0), None);
        assert_eq!(identify("lo", &root.0), None);
        assert_eq!(identify("wlan0", &root.0), None); // no sysfs entry at all
    }

    #[test]
    fn android_without_a_product_file_is_still_labelled() {
        let root = Root::new("noproduct");
        root.interface("usb0", Some("rndis_host"), None);
        assert_eq!(
            identify("usb0", &root.0),
            Some(Phone {
                kind: PhoneKind::Android,
                name: None
            })
        );
    }

    #[test]
    fn product_name_is_sanitized() {
        let root = Root::new("sanitized");
        root.interface("usb0", Some("rndis_host"), Some("\x1b[2JPixel 6"));
        assert_eq!(
            identify("usb0", &root.0).unwrap().name.as_deref(),
            Some("[2JPixel 6")
        );
    }

    #[test]
    fn connected_lists_every_phone() {
        let root = Root::new("connected");
        root.interface("enp3s0", Some("r8169"), None)
            .interface("usb0", Some("rndis_host"), Some("Pixel 6"))
            .interface("eth1", Some("ipheth"), None);
        assert_eq!(
            connected(&root.0),
            [
                (
                    "eth1".to_owned(),
                    Phone {
                        kind: PhoneKind::IPhone,
                        name: None
                    }
                ),
                (
                    "usb0".to_owned(),
                    Phone {
                        kind: PhoneKind::Android,
                        name: Some("Pixel 6".into())
                    }
                ),
            ]
        );
        assert_eq!(connected(&root.0.join("nowhere")), []);
    }

    #[test]
    fn android_status_with_a_phone_plugged_in() {
        let root = Root::new("plugged");
        root.modules(
            "kernel/drivers/net/usb/rndis_host.ko.zst: kernel/drivers/net/usb/cdc_ether.ko.zst\n",
            "",
        )
        .interface("usb0", Some("rndis_host"), Some("Pixel 6"));
        let status = android_status(&root.0, Some(RELEASE));
        assert_eq!(
            (status.device, status.installed, status.hints.len()),
            (PhoneKind::Android, true, 0)
        );
        assert_eq!(status.detail.as_deref(), Some("Pixel 6 connected as usb0"));
    }

    #[test]
    fn android_status_explains_how_to_connect() {
        let root = Root::new("explain");
        root.modules("kernel/drivers/net/usb/rndis_host.ko.zst:\n", "");
        let status = android_status(&root.0, Some(RELEASE));
        assert!(status.installed && status.detail.is_none());
        assert!(status.hints[0].contains("turn on USB tethering"));
    }

    #[test]
    fn android_status_when_the_module_is_missing() {
        let root = Root::new("nomodule");
        root.modules("", "");
        let status = android_status(&root.0, Some(RELEASE));
        assert!(!status.installed);
        assert!(status.hints[0].contains("rndis_host kernel module missing"));
    }
}
