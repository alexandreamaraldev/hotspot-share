//! hotspot-share: share an internet connection through a Wi-Fi hotspot.

pub mod backend;
pub mod cli;
pub mod config;
pub mod error;
pub mod http;
pub mod install;
pub mod models;
pub mod phones;
pub mod platforms;
pub mod selection;
pub mod selfupdate;
mod suggest;
pub mod usbmux;
