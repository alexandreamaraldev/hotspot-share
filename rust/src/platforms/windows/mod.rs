//! Windows Mobile Hotspot.

pub mod backend;
#[cfg(windows)]
pub mod network;
#[cfg(windows)]
pub mod winrt;

pub use backend::WindowsHotspotBackend;
