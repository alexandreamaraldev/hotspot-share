//! Rust port of hotspot-share: share an internet connection through a Wi-Fi hotspot.
//!
//! The python package in `src/hotspot_share` is the reference implementation
//! until the port reaches parity.

pub mod backend;
pub mod cli;
pub mod config;
pub mod error;
pub mod http;
pub mod models;
pub mod phones;
pub mod platforms;
pub mod selection;
pub mod selfupdate;
pub mod usbmux;
