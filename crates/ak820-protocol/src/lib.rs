//! Core protocol library for the Epomaker / Ajazz AK820 Pro keyboard.
//!
//! Phase 0 scope: device enumeration, HID connection, framing primitives, probe command.
//! Phase 1 scope: lighting transaction (apply 20 modes with RGB + rainbow + brightness +
//! speed + direction).

pub mod commands;
pub mod device;
pub mod error;
pub mod protocol;
#[cfg(target_os = "windows")]
pub mod win;

pub use device::{enumerate, probe_interfaces, Connection, DeviceInfo, InterfaceProbe};
pub use error::{Error, Result};
pub use protocol::{Frame, ReportId};

/// Sonix Technology Co. Ltd. — confirmed against the live device.
pub const VENDOR_ID: u16 = 0x0C45;

/// Known product IDs for the AK820 / AK820 Pro family.
pub const PRODUCT_IDS: &[u16] = &[
    0x8009, // wired + 2.4 GHz dongle mode
    0xFEFE, // Bluetooth 5.1 mode (separate HID stack)
    0x7140, // ISP/bootloader mode (do not poke without intent)
];

/// Sonix vendor control collection. The keyboard's hardware Mac/Win switch
/// changes its USB personality:
/// - Mac mode: `usage_page 0xFF68` (interface 2), online-driver `0xAA` frame
///   protocol over 64-byte output reports (plus a `0xFF67` 4 KB TFT node).
/// - Win mode: `usage_page 0xFF13` (interface 3), prefix-`0x04` transaction
///   protocol over unnumbered feature reports (see [`win`]); `0xFF68`
///   becomes the 4096-byte bulk (TFT) channel.
pub const CONTROL_INTERFACE: i32 = 2;
