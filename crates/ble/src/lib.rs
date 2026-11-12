//! The GATT boundary, and a host backed implementation of it.
//!
//! Every charger protocol in this workspace sits on top of [`Link`]: connect,
//! list what the device exposes, subscribe, write, wait for a notification.
//! Nothing above it knows whether the bytes came off a radio or out of a file.
//!
//! That boundary is the whole reason the decoder is testable. The Ovonic's
//! protocol is not documented anywhere, so the only way to learn it is to
//! record real traffic and stare at it. [`Replay`] feeds a recorded session
//! back through the same code path a radio drives, which means a decoder fix
//! is a unit test rather than another trip to the bench with a battery on
//! charge.
//!
//! # How this differs from a transport for a known device
//!
//! It does not take the characteristic UUIDs as given. A transport written
//! against a published protocol hard codes them and fails loudly when one is
//! missing. Here the UUIDs are the thing being discovered, so [`Link::survey`]
//! hands back everything the device exposes and [`Link::subscribe_all`] turns
//! on every characteristic that can notify. Narrowing comes later, once the
//! captures say which ones carry anything.

pub mod capture;
mod host;
mod replay;

pub use capture::{Capture, Direction, Event};
pub use host::{HostLink, Sighting, Survey, Target};
pub use replay::Replay;

use std::time::Duration;

/// A full 128 bit characteristic or service identifier.
pub type Uuid = uuid::Uuid;

/// One value pushed by the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    /// The characteristic it arrived on.
    pub characteristic: Uuid,
    /// The value, exactly as it came off the wire.
    pub value: Vec<u8>,
    /// How long after the link came up it arrived.
    ///
    /// Carried here rather than stamped by the caller because cadence is one
    /// of the open questions: a charger that pushes every 500 ms and one that
    /// answers only when asked need different code above, and the gap between
    /// notifications is the only evidence of which this is.
    pub at: Duration,
}

/// What a characteristic allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Properties {
    /// Can be read on demand.
    pub read: bool,
    /// Can be written with a response.
    pub write: bool,
    /// Can be written without one.
    pub write_without_response: bool,
    /// Pushes values, unacknowledged.
    pub notify: bool,
    /// Pushes values, acknowledged.
    pub indicate: bool,
}

impl Properties {
    /// Whether this characteristic can push values at all.
    pub fn pushes(&self) -> bool {
        self.notify || self.indicate
    }

    /// Whether anything can be sent to this characteristic.
    pub fn writable(&self) -> bool {
        self.write || self.write_without_response
    }

    /// The short form used in listings, in the order a GATT browser shows it.
    pub fn flags(&self) -> String {
        let mut out = String::new();
        for (set, name) in [
            (self.read, "read"),
            (self.write, "write"),
            (self.write_without_response, "write-nr"),
            (self.notify, "notify"),
            (self.indicate, "indicate"),
        ] {
            if set {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(name);
            }
        }
        if out.is_empty() {
            out.push_str("none");
        }
        out
    }
}

/// One characteristic on the connected device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Characteristic {
    /// Which service it belongs to.
    pub service: Uuid,
    /// Its own identifier.
    pub uuid: Uuid,
    /// What it allows.
    pub properties: Properties,
}

/// A GATT central, reduced to what charger discovery needs.
#[allow(
    async_fn_in_trait,
    reason = "single threaded, nothing here needs to be Send"
)]
pub trait Link {
    /// Why an operation failed.
    type Error: std::error::Error;

    /// Find the device and connect to it.
    async fn connect(&mut self) -> Result<(), Self::Error>;

    /// Drop the connection and release the radio.
    async fn disconnect(&mut self) -> Result<(), Self::Error>;

    /// Everything the connected device exposes.
    fn survey(&self) -> &[Characteristic];

    /// Subscribe to every characteristic that can push values.
    ///
    /// Returns the ones it managed to subscribe to. A characteristic that
    /// advertises notify and then refuses is worth knowing about and is not
    /// worth aborting over, so failures are skipped rather than returned.
    async fn subscribe_all(&mut self) -> Result<Vec<Uuid>, Self::Error>;

    /// Read a characteristic on demand.
    async fn read(&mut self, characteristic: &Uuid) -> Result<Vec<u8>, Self::Error>;

    /// Send bytes to a characteristic.
    async fn write(&mut self, characteristic: &Uuid, data: &[u8]) -> Result<(), Self::Error>;

    /// Wait for the next pushed value, giving up after `timeout`.
    ///
    /// `Ok(None)` means the timeout expired with the link still up, which is
    /// ordinary: a charger with nothing plugged in may have nothing to say.
    /// An error means the link itself is in trouble.
    async fn next(&mut self, timeout: Duration) -> Result<Option<Notification>, Self::Error>;

    /// Whether the stack still believes the link is up.
    ///
    /// Needed because silence is ambiguous. Nothing is read unless the device
    /// pushes, and a device that has dropped the link simply stops pushing, so
    /// without this a dead link and an idle one look identical. That is fatal
    /// for a tool whose job is to run for the length of a charge.
    async fn connected(&self) -> bool;
}

/// Shorten a Bluetooth SIG identifier to the 16 bit form it is written in.
///
/// Anything outside the SIG base range is left whole, because for a vendor
/// UUID the whole thing is the identity.
pub fn short(uuid: &Uuid) -> String {
    let bytes = uuid.as_bytes();
    const SIG_BASE_TAIL: [u8; 12] = [
        0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B, 0x34, 0xFB,
    ];
    if bytes[0] == 0 && bytes[1] == 0 && bytes[4..] == SIG_BASE_TAIL {
        format!("{:02X}{:02X}", bytes[2], bytes[3])
    } else {
        uuid.to_string()
    }
}

/// Render bytes as spaced hex, the way every capture in `captures/` is written.
pub fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Parse spaced, run together or `0x` prefixed hex back into bytes.
///
/// Accepts what a human types at a shell prompt, because the whole point of
/// `chargedeck poke` is trying a hypothesis quickly.
pub fn unhex(text: &str) -> Result<Vec<u8>, String> {
    let cleaned: String = text
        .replace("0x", " ")
        .replace("0X", " ")
        .chars()
        .filter(|character| !character.is_whitespace() && *character != ',' && *character != '-')
        .collect();
    if cleaned.len() % 2 != 0 {
        return Err(format!(
            "{} hex digits is an odd number, so they do not make whole bytes",
            cleaned.len()
        ));
    }
    (0..cleaned.len())
        .step_by(2)
        .map(|index| {
            u8::from_str_radix(&cleaned[index..index + 2], 16)
                .map_err(|_| format!("{} is not hex", &cleaned[index..index + 2]))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sig_uuids_shorten_and_vendor_uuids_do_not() {
        let sig = Uuid::parse_str("0000fff0-0000-1000-8000-00805f9b34fb").unwrap();
        assert_eq!(short(&sig), "FFF0");
        let vendor = Uuid::parse_str("0000fff0-0000-1000-8000-00805f9b34fc").unwrap();
        assert_eq!(short(&vendor), vendor.to_string());
    }

    #[test]
    fn hex_round_trips_through_every_spelling_a_human_uses() {
        let bytes = vec![0x0F, 0x03, 0xFE, 0x00];
        assert_eq!(hex(&bytes), "0F 03 FE 00");
        for spelling in [
            "0F 03 FE 00",
            "0f03fe00",
            "0x0F,0x03,0xFE,0x00",
            "0F-03-FE-00",
        ] {
            assert_eq!(unhex(spelling).unwrap(), bytes, "failed on {spelling}");
        }
    }

    #[test]
    fn an_odd_digit_count_is_rejected_rather_than_padded() {
        assert!(unhex("0F 3").is_err());
    }

    #[test]
    fn flags_read_in_gatt_browser_order() {
        let properties = Properties {
            read: true,
            notify: true,
            ..Properties::default()
        };
        assert_eq!(properties.flags(), "read notify");
        assert_eq!(Properties::default().flags(), "none");
    }
}
