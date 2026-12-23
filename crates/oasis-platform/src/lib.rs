//! Platform service abstractions.
//!
//! Traits for hardware/OS services that differ across platforms (PSP, Linux,
//! UE5). The `DesktopPlatform` provides a default implementation using
//! `std` facilities for development and Pi deployment.

mod local_time;
mod services;

pub use local_time::local_offset_secs;
pub use services::{
    BatteryState, CpuClock, DesktopPlatform, HttpResponse, NetworkService, OskResult, OskService,
    Platform, PowerInfo, PowerService, SystemTime, TimeService, UsbService, UsbState, WifiInfo,
};

#[cfg(test)]
mod tests;
