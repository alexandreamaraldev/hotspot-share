//! Rust port of hotspot-share: share an internet connection through a Wi-Fi hotspot.
//!
//! The python package in `src/hotspot_share` is the reference implementation
//! until the port reaches parity.

pub mod cli;
pub mod config;
pub mod error;
pub mod selection;
