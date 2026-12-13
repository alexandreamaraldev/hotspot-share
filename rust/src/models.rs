//! Platform-neutral views of adapters, upstream connections and hotspot state.

use std::fmt;

/// A Wi-Fi adapter able to broadcast the hotspot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transmitter {
    pub name: String,
    pub description: String,
    pub id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PhoneKind {
    IPhone,
    Android,
}

impl fmt::Display for PhoneKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PhoneKind::IPhone => "iPhone",
            PhoneKind::Android => "Android",
        })
    }
}

/// A phone tethering over USB: what it is and, when it can be read, what its owner called it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phone {
    pub kind: PhoneKind,
    pub name: Option<String>,
}

/// An upstream connection whose internet access can be shared (the receiver).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub name: String,
    pub adapter: String,
    pub id: String,
    pub connected: bool,
    pub primary: bool,
    /// Set when the connection is a phone plugged in over USB.
    pub phone: Option<Phone>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HotspotStatus {
    pub active: bool,
    pub ssid: Option<String>,
    pub transmitter: Option<String>,
    pub clients: Option<u32>,
    pub max_clients: Option<u32>,
}

/// Whether what a phone needs to tether over USB is present (`device` says which phone).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverStatus {
    pub installed: bool,
    pub name: String,
    pub version: Option<String>,
    pub hints: Vec<String>,
    pub device: PhoneKind,
    /// e.g. the phones currently connected.
    pub detail: Option<String>,
}
