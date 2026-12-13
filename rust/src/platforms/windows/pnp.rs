//! Tie a network adapter to the USB device behind it (registry + cfgmgr32).

use crate::phones::clean_name;

pub const APPLE_USB_VENDOR: &str = "VID_05AC";

/// The three lookups everything else is built on; [`Cfgmgr`] does them for real.
pub trait Pnp {
    /// The device instance of `adapter_id` (`{GUID}`), e.g. `USB\VID_05AC&PID_12A8&MI_02\...`.
    fn instance_id(&self, adapter_id: &str) -> Option<String>;
    fn parent_instance_id(&self, instance_id: &str) -> Option<String>;
    /// The product string the device reports in its USB descriptor, e.g. "iPhone" or "Pixel 6".
    fn bus_reported_description(&self, instance_id: &str) -> Option<String>;
}

/// Instance id of the USB device that owns `adapter_id`; `None` if it is not USB.
///
/// Phones expose the network adapter as one interface (`...&MI_02`) of a
/// composite device (`USB\VID_05AC&PID_12A8\<serial>`); some Android phones
/// expose only RNDIS, and then the adapter is the device itself.
pub fn usb_device_id(pnp: &dyn Pnp, adapter_id: &str) -> Option<String> {
    let instance = pnp.instance_id(adapter_id)?;
    let upper = instance.to_uppercase();
    if !upper.starts_with("USB\\") {
        return None;
    }
    if upper.contains("&MI_") {
        pnp.parent_instance_id(&instance)
    } else {
        Some(instance)
    }
}

/// `(vendor, serial)` of the USB device behind `adapter_id`.
pub fn usb_serial(pnp: &dyn Pnp, adapter_id: &str) -> Option<(String, String)> {
    let device = usb_device_id(pnp, adapter_id)?;
    let (bus, rest) = device.split_once('\\')?;
    let (ids, serial) = rest.split_once('\\').unwrap_or((rest, ""));
    let vendor = ids.split('&').next().unwrap_or_default().to_uppercase();
    (bus.eq_ignore_ascii_case("USB") && !serial.is_empty()).then(|| (vendor, serial.to_owned()))
}

/// Serial of the Apple USB device behind `adapter_id`; `None` if it is not one.
pub fn apple_usb_serial(pnp: &dyn Pnp, adapter_id: &str) -> Option<String> {
    usb_serial(pnp, adapter_id)
        .filter(|(vendor, _)| vendor == APPLE_USB_VENDOR)
        .map(|(_, serial)| serial)
}

/// The product name the USB device behind `adapter_id` reports about itself.
pub fn usb_product(pnp: &dyn Pnp, adapter_id: &str) -> Option<String> {
    let device = usb_device_id(pnp, adapter_id)?;
    clean_name(&pnp.bus_reported_description(&device)?)
}

#[cfg(windows)]
pub use native::Cfgmgr;

#[cfg(windows)]
mod native {
    use ::windows::Win32::Devices::DeviceAndDriverInstallation::{
        CM_Get_DevNode_PropertyW, CM_Get_Device_IDW, CM_Get_Parent, CM_LOCATE_DEVNODE_NORMAL,
        CM_Locate_DevNodeW, CR_SUCCESS,
    };
    use ::windows::Win32::Devices::Properties::{
        DEVPKEY_Device_BusReportedDeviceDesc, DEVPROP_TYPE_STRING, DEVPROPTYPE,
    };
    use ::windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    use ::windows::core::HSTRING;

    use super::Pnp;

    const NET_CLASS: &str = "{4d36e972-e325-11ce-bfc1-08002be10318}";
    const MAX_DEVICE_ID: usize = 200;

    fn utf16_until_nul(buffer: &[u16]) -> String {
        let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        String::from_utf16_lossy(&buffer[..end])
    }

    fn locate(instance_id: &str) -> Option<u32> {
        let mut node = 0;
        // SAFETY: valid out pointer and NUL-terminated id.
        let result = unsafe {
            CM_Locate_DevNodeW(
                &mut node,
                &HSTRING::from(instance_id),
                CM_LOCATE_DEVNODE_NORMAL,
            )
        };
        (result == CR_SUCCESS).then_some(node)
    }

    /// The real registry and configuration manager.
    pub struct Cfgmgr;

    impl Pnp for Cfgmgr {
        fn instance_id(&self, adapter_id: &str) -> Option<String> {
            let key = HSTRING::from(format!(
                r"SYSTEM\CurrentControlSet\Control\Network\{NET_CLASS}\{adapter_id}\Connection"
            ));
            let mut buffer = [0u16; 512];
            let mut size = std::mem::size_of_val(&buffer) as u32;
            // SAFETY: buffer and size describe the same writable memory.
            let result = unsafe {
                RegGetValueW(
                    HKEY_LOCAL_MACHINE,
                    &key,
                    &HSTRING::from("PnpInstanceID"),
                    RRF_RT_REG_SZ,
                    None,
                    Some(buffer.as_mut_ptr().cast()),
                    Some(&mut size),
                )
            };
            result.is_ok().then(|| utf16_until_nul(&buffer))
        }

        fn parent_instance_id(&self, instance_id: &str) -> Option<String> {
            let node = locate(instance_id)?;
            let mut parent = 0;
            // SAFETY: valid out pointer.
            if unsafe { CM_Get_Parent(&mut parent, node, 0) } != CR_SUCCESS {
                return None;
            }
            let mut buffer = [0u16; MAX_DEVICE_ID];
            // SAFETY: the slice carries its length.
            (unsafe { CM_Get_Device_IDW(parent, &mut buffer, 0) } == CR_SUCCESS)
                .then(|| utf16_until_nul(&buffer))
        }

        fn bus_reported_description(&self, instance_id: &str) -> Option<String> {
            let node = locate(instance_id)?;
            let mut kind = DEVPROPTYPE::default();
            let mut buffer = [0u16; 256];
            let mut size = std::mem::size_of_val(&buffer) as u32;
            // SAFETY: buffer and size describe the same writable memory.
            let result = unsafe {
                CM_Get_DevNode_PropertyW(
                    node,
                    &DEVPKEY_Device_BusReportedDeviceDesc,
                    &mut kind,
                    Some(buffer.as_mut_ptr().cast()),
                    &mut size,
                    0,
                )
            };
            (result == CR_SUCCESS && kind == DEVPROP_TYPE_STRING).then(|| utf16_until_nul(&buffer))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn unknown_adapter_has_no_pnp_device() {
            assert_eq!(
                Cfgmgr.instance_id("{00000000-0000-0000-0000-000000000000}"),
                None
            );
        }

        #[test]
        fn real_device_property_lookup_of_a_missing_device() {
            assert_eq!(
                Cfgmgr.bus_reported_description("USB\\VID_0000&PID_0000\\does-not-exist"),
                None
            );
            assert_eq!(
                Cfgmgr.parent_instance_id("USB\\VID_0000&PID_0000\\does-not-exist"),
                None
            );
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Registry and cfgmgr32 faked with real instance ids.
    pub struct FakePnp {
        pub instance: Option<&'static str>,
        pub parent: Option<&'static str>,
        pub product: Option<&'static str>,
    }

    impl Pnp for FakePnp {
        fn instance_id(&self, _: &str) -> Option<String> {
            self.instance.map(Into::into)
        }
        fn parent_instance_id(&self, _: &str) -> Option<String> {
            self.parent.map(Into::into)
        }
        fn bus_reported_description(&self, instance_id: &str) -> Option<String> {
            let known = Some(instance_id) == self.parent || Some(instance_id) == self.instance;
            self.product.filter(|_| known).map(Into::into)
        }
    }

    pub const PIXEL_RNDIS_INTERFACE: &str = "USB\\VID_18D1&PID_4EE3&MI_00\\7&2B1A4C0&0&0000";
    pub const PIXEL_COMPOSITE: &str = "USB\\VID_18D1&PID_4EE3\\1A2B3C4D5E6F";
    const SAMSUNG_RNDIS_ONLY: &str = "USB\\VID_04E8&PID_6863\\R58M123ABCD";
    const IPHONE_INTERFACE: &str = "USB\\VID_05AC&PID_12A8&MI_02\\9&30B36D8D&0&0002";
    const IPHONE_COMPOSITE: &str = "USB\\VID_05AC&PID_12A8\\0000810100012D542E28801E";

    fn fake(
        instance: Option<&'static str>,
        parent: Option<&'static str>,
        product: Option<&'static str>,
    ) -> FakePnp {
        FakePnp {
            instance,
            parent,
            product,
        }
    }

    #[test]
    fn composite_device_is_the_parent_of_the_adapter_interface() {
        let pnp = fake(
            Some(PIXEL_RNDIS_INTERFACE),
            Some(PIXEL_COMPOSITE),
            Some("Pixel 6"),
        );
        assert_eq!(usb_device_id(&pnp, "{x}").as_deref(), Some(PIXEL_COMPOSITE));
        assert_eq!(
            usb_serial(&pnp, "{x}"),
            Some(("VID_18D1".into(), "1A2B3C4D5E6F".into()))
        );
        assert_eq!(usb_product(&pnp, "{x}").as_deref(), Some("Pixel 6"));
        assert_eq!(apple_usb_serial(&pnp, "{x}"), None); // a Google device
    }

    #[test]
    fn rndis_only_phone_is_its_own_device() {
        let pnp = fake(Some(SAMSUNG_RNDIS_ONLY), None, Some("SAMSUNG_Android"));
        assert_eq!(
            usb_device_id(&pnp, "{x}").as_deref(),
            Some(SAMSUNG_RNDIS_ONLY)
        );
        assert_eq!(usb_product(&pnp, "{x}").as_deref(), Some("SAMSUNG_Android"));
    }

    #[test]
    fn iphone_serial_comes_from_the_parent() {
        let pnp = fake(
            Some(IPHONE_INTERFACE),
            Some(IPHONE_COMPOSITE),
            Some("iPhone"),
        );
        assert_eq!(
            apple_usb_serial(&pnp, "{x}").as_deref(),
            Some("0000810100012D542E28801E")
        );
    }

    #[test]
    fn adapters_that_are_not_usb_have_no_usb_device() {
        for instance in [
            None,
            Some("PCI\\VEN_8086&DEV_2723\\4&1&0&00E0"),
            Some("ROOT\\NET\\0000"),
        ] {
            let pnp = fake(instance, Some("PCI\\parent"), Some("x"));
            assert_eq!(usb_device_id(&pnp, "{x}"), None);
            assert_eq!(usb_product(&pnp, "{x}"), None);
            assert_eq!(apple_usb_serial(&pnp, "{x}"), None);
        }
    }

    #[test]
    fn unreadable_product_is_none() {
        let pnp = fake(Some(PIXEL_RNDIS_INTERFACE), Some(PIXEL_COMPOSITE), None);
        assert_eq!(usb_product(&pnp, "{x}"), None);
    }

    #[test]
    fn product_is_sanitized() {
        let pnp = fake(
            Some(PIXEL_RNDIS_INTERFACE),
            Some(PIXEL_COMPOSITE),
            Some("\x1b[2JPixel\n6"),
        );
        assert_eq!(usb_product(&pnp, "{x}").as_deref(), Some("[2JPixel6"));
    }
}
