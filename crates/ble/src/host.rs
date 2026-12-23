//! The host operating system's Bluetooth stack, behind the [`Link`] boundary.
//!
//! That is CoreBluetooth on a Mac and BlueZ on a Raspberry Pi, both by way of
//! `btleplug`. Either one has a perfectly good BLE central in it, so nothing
//! extra needs plugging in to talk to the charger: no ESP32, no dongle. A dongle only earns its place if
//! the traffic between the vendor app and the charger has to be watched
//! without joining in, which is a different job from this one.
//!
//! # What this cannot tell you
//!
//! Timing with any authority. The host stack scans, connects and bonds on a
//! schedule of its own and this file sets no deadlines inside a connection, so
//! a measured interval between two notifications is the charger's cadence plus
//! whatever the operating system added. Good enough to tell "pushes continuously" from
//! "answers only when asked", not good enough to size a buffer on.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use btleplug::api::{
    Central, CharPropFlags, Manager as _, Peripheral as _, PeripheralProperties, ScanFilter,
    WriteType,
};
use btleplug::platform::{Adapter, Manager, Peripheral};
use futures::{Stream, StreamExt};

use crate::{short, Characteristic, Link, Notification, Properties, Uuid};

/// How long to wait between sweeps of the scan results.
const SCAN_POLL: Duration = Duration::from_millis(250);

/// How long to give one connection attempt.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

/// How long to give service discovery.
const DISCOVER_TIMEOUT: Duration = Duration::from_secs(20);

/// What to check when a scan saw nothing at all, on this operating system.
#[cfg(target_os = "macos")]
const NOTHING_SEEN: &str = "Check that the terminal has Bluetooth permission in System Settings, \
     Privacy and Security";
#[cfg(not(target_os = "macos"))]
const NOTHING_SEEN: &str = "Check that Bluetooth is running and switched on: \
     `systemctl status bluetooth`, then `rfkill list bluetooth`";

/// Why a host Bluetooth operation failed.
///
/// The stack's own error is kept as text so this stays cloneable and
/// comparable, which makes it assertable in a test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The machine has no usable Bluetooth adapter.
    NoAdapter,
    /// Nothing matching turned up before the scan gave up.
    NotFound {
        /// What was being looked for.
        wanted: String,
        /// How many devices were seen in total, matching or not.
        ///
        /// Zero is the useful case: no devices at all means the radio is
        /// reporting nothing, which on macOS is a missing Bluetooth
        /// permission far more often than it is an absent charger.
        seen: usize,
    },
    /// An operation was attempted with nothing connected.
    NotConnected,
    /// The connected device has no such characteristic.
    NoSuchCharacteristic(String),
    /// That characteristic does not allow what was asked of it.
    NotAllowed {
        /// Which characteristic.
        characteristic: String,
        /// What was attempted.
        operation: &'static str,
        /// What it does allow.
        allows: String,
    },
    /// The notification stream ended, which means the link went away.
    StreamEnded,
    /// The Bluetooth stack reported a failure.
    Radio(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NoAdapter => write!(f, "no Bluetooth adapter is available"),
            Error::NotFound { wanted, seen: 0 } => write!(
                f,
                "nothing matching {wanted} answered, and no Bluetooth devices were seen at all. \
                 {NOTHING_SEEN}"
            ),
            Error::NotFound { wanted, seen } => {
                write!(
                    f,
                    "nothing matching {wanted} answered, out of {seen} devices seen"
                )
            }
            Error::NotConnected => write!(f, "nothing is connected"),
            Error::NoSuchCharacteristic(uuid) => {
                write!(f, "the device has no characteristic {uuid}")
            }
            Error::NotAllowed {
                characteristic,
                operation,
                allows,
            } => write!(
                f,
                "characteristic {characteristic} does not allow {operation}; it allows {allows}"
            ),
            Error::StreamEnded => write!(f, "the connection dropped"),
            Error::Radio(message) => write!(f, "the Bluetooth stack failed: {message}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<btleplug::Error> for Error {
    fn from(error: btleplug::Error) -> Self {
        Error::Radio(error.to_string())
    }
}

/// What one scan saw of one device.
#[derive(Debug, Clone)]
pub struct Sighting {
    /// Its advertised name, where it gave one.
    pub name: Option<String>,
    /// The stack's handle for it, which on macOS is not a MAC address.
    pub id: String,
    /// Signal strength in dBm at the time of the sighting.
    pub rssi: Option<i16>,
    /// Every service identifier in the advertisement.
    pub services: Vec<String>,
    /// Manufacturer data, by company identifier.
    pub manufacturer: BTreeMap<u16, Vec<u8>>,
    /// Whether the name looks like it could be the charger.
    pub interesting: bool,
}

impl Sighting {
    /// Whether this sighting already says more than another of the same device.
    ///
    /// A device is seen repeatedly, sometimes with more data each time, so the
    /// richer sighting wins rather than the latest one.
    fn richer_than(&self, other: &Sighting) -> bool {
        (self.name.is_some() && other.name.is_none())
            || self.services.len() > other.services.len()
            || self.manufacturer.len() > other.manufacturer.len()
    }
}

/// Everything one scan learned.
#[derive(Debug, Clone)]
pub struct Survey {
    /// Devices whose name suggests they might be the charger.
    pub candidates: Vec<Sighting>,
    /// Every device seen, candidate or not.
    pub everything: Vec<Sighting>,
}

/// Names a charger of this family advertises, best first.
///
/// Ordered, and the order matters: the device that matches earliest wins, so
/// an `X1 Ultra` beats something that merely has `charger` in its name. The
/// generic Bluetooth module names that were in this list during discovery are
/// gone. They earned their place when the charger's advertised name was
/// unknown and anything might have been it, and they are a liability now that
/// it is known, because `BT05` is a name any nameless module might wear.
const LIKELY: &[&str] = &["x1 ultra", "x2 pro", "ovonic", "x1", "x2", "charger"];

/// How well a name matches, lower being better, or nothing for no match.
fn match_rank(name: Option<&str>) -> Option<usize> {
    let name = name?.to_ascii_lowercase();
    LIKELY.iter().position(|needle| name.contains(needle))
}

/// Whether an advertised name is worth a second look.
fn looks_like_a_charger(name: Option<&str>) -> bool {
    match_rank(name).is_some()
}

/// A charger reached over the host's own Bluetooth adapter.
pub struct HostLink {
    adapter: Adapter,
    peripheral: Option<Peripheral>,
    characteristics: BTreeMap<Uuid, btleplug::api::Characteristic>,
    discovered: Vec<Characteristic>,
    notifications:
        Option<std::pin::Pin<Box<dyn Stream<Item = btleplug::api::ValueNotification> + Send>>>,
    /// When the link came up, so notifications can be stamped relative to it.
    opened: Option<Instant>,
    /// How long to scan before giving up.
    scan_for: Duration,
    /// How to pick the device out of the scan.
    target: Target,
    /// Print every byte in and out.
    trace: bool,
    /// Force writes to go without a response.
    ///
    /// The vendor app calls `setWriteType(WRITE_TYPE_NO_RESPONSE)` before
    /// every write to FFF2, and a serial bridge module often forwards only
    /// those. Writing with a response to such a module is accepted at the
    /// GATT layer and then goes nowhere, which looks exactly like a charger
    /// that ignores a correct command.
    force_no_response: bool,
}

/// How to pick one device out of a scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// The first device whose name looks like a charger's.
    Guess,
    /// The first device whose name contains this, case insensitively.
    Name(String),
    /// The device with this stack handle, as `scan` printed it.
    Id(String),
}

impl std::fmt::Display for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Target::Guess => write!(f, "a charger"),
            Target::Name(name) => write!(f, "name containing {name:?}"),
            Target::Id(id) => write!(f, "id {id}"),
        }
    }
}

/// Written by hand because the notification stream is a boxed trait object
/// with no `Debug`, and because what matters about this is whether it is
/// connected and what it found rather than the contents of the stream.
impl std::fmt::Debug for HostLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostLink")
            .field("connected", &self.peripheral.is_some())
            .field("characteristics", &self.discovered.len())
            .field("scan_for", &self.scan_for)
            .field("target", &self.target)
            .field("trace", &self.trace)
            .field("force_no_response", &self.force_no_response)
            .finish()
    }
}

impl HostLink {
    /// Take the first Bluetooth adapter the machine offers.
    pub async fn open(scan_for: Duration, target: Target, trace: bool) -> Result<Self, Error> {
        let manager = Manager::new().await?;
        let adapter = manager
            .adapters()
            .await?
            .into_iter()
            .next()
            .ok_or(Error::NoAdapter)?;
        Ok(Self {
            adapter,
            peripheral: None,
            characteristics: BTreeMap::new(),
            discovered: Vec::new(),
            notifications: None,
            opened: None,
            scan_for,
            target,
            trace,
            force_no_response: false,
        })
    }

    /// Send every write without a response, as the vendor app does.
    pub fn force_no_response(&mut self, force: bool) {
        self.force_no_response = force;
    }

    /// Scan and report everything in range, without connecting.
    ///
    /// The safe first step. If the charger does not appear here then no
    /// protocol work will help, and the problem is pairing mode or an
    /// operating system permission rather than anything in this workspace.
    pub async fn scan(&self) -> Result<Survey, Error> {
        // Unfiltered deliberately. The charger's service is one of the things
        // being discovered, so a filter could only hide the answer, and seeing
        // every device in range is what separates an absent charger from a
        // radio that is not reporting.
        self.adapter.start_scan(ScanFilter::default()).await?;

        let mut elapsed = Duration::ZERO;
        let mut seen: BTreeMap<String, Sighting> = BTreeMap::new();
        while elapsed < self.scan_for {
            for peripheral in self.adapter.peripherals().await? {
                let Some(properties) = peripheral.properties().await? else {
                    continue;
                };
                let id = format!("{:?}", peripheral.id());
                let sighting = sighting(&id, &properties);
                match seen.get(&id) {
                    Some(existing) if existing.richer_than(&sighting) => {}
                    _ => {
                        seen.insert(id, sighting);
                    }
                }
            }
            tokio::time::sleep(SCAN_POLL).await;
            elapsed += SCAN_POLL;
        }

        self.adapter.stop_scan().await.ok();
        let everything: Vec<Sighting> = seen.into_values().collect();
        let candidates = everything
            .iter()
            .filter(|sighting| sighting.interesting)
            .cloned()
            .collect();
        Ok(Survey {
            candidates,
            everything,
        })
    }

    /// Find the target device, without connecting to it.
    async fn find(&mut self) -> Result<Peripheral, Error> {
        self.adapter.start_scan(ScanFilter::default()).await?;

        let mut elapsed = Duration::ZERO;
        let mut seen = 0usize;
        let found = loop {
            let (candidate, count) = self.candidate().await?;
            seen = seen.max(count);
            if let Some(peripheral) = candidate {
                break Some(peripheral);
            }
            if elapsed >= self.scan_for {
                break None;
            }
            tokio::time::sleep(SCAN_POLL).await;
            elapsed += SCAN_POLL;
        };

        self.adapter.stop_scan().await.ok();
        found.ok_or_else(|| Error::NotFound {
            wanted: self.target.to_string(),
            seen,
        })
    }

    /// The best scan result matching the target, and how many were seen.
    ///
    /// The best rather than the first. Scan results come back in whatever
    /// order the stack felt like, so taking the first match means that with
    /// two chargers in the room, or one charger and something else with a
    /// matching name, which one you get changes between runs. Ranking by how
    /// well the name matches and then by signal strength makes it the charger
    /// on the desk, every time.
    async fn candidate(&mut self) -> Result<(Option<Peripheral>, usize), Error> {
        let peripherals = self.adapter.peripherals().await?;
        let total = peripherals.len();
        let mut best: Option<(usize, i16, Peripheral, String)> = None;

        for peripheral in peripherals {
            let Some(properties) = peripheral.properties().await? else {
                continue;
            };
            let name = properties
                .local_name
                .as_deref()
                .or(properties.advertisement_name.as_deref());
            let id = format!("{:?}", peripheral.id());

            let rank = match &self.target {
                Target::Guess => match match_rank(name) {
                    Some(rank) => rank,
                    None => continue,
                },
                Target::Name(wanted) => {
                    let matches = name.is_some_and(|name| {
                        name.to_ascii_lowercase()
                            .contains(&wanted.to_ascii_lowercase())
                    });
                    if !matches {
                        continue;
                    }
                    0
                }
                // Substring, because the stack's handle is printed inside a
                // wrapper type and a human pasting it back may not include
                // the wrapper.
                Target::Id(wanted) => {
                    if !id.contains(wanted.as_str()) {
                        continue;
                    }
                    0
                }
            };

            // Missing signal strength sorts last rather than first, so a
            // peripheral the stack has cached but not heard from recently
            // does not beat one that is actually in the room.
            let rssi = properties.rssi.unwrap_or(i16::MIN);
            let better = match &best {
                Some((best_rank, best_rssi, _, _)) => {
                    rank < *best_rank || (rank == *best_rank && rssi > *best_rssi)
                }
                None => true,
            };
            if better {
                best = Some((
                    rank,
                    rssi,
                    peripheral,
                    name.unwrap_or("unnamed device").to_string(),
                ));
            }
        }

        match best {
            Some((_, rssi, peripheral, name)) => {
                if self.trace {
                    println!("  chose {name} at {rssi} dBm");
                }
                Ok((Some(peripheral), total))
            }
            None => Ok((None, total)),
        }
    }

    /// The host stack's handle for one of our UUIDs.
    fn characteristic(&self, wanted: &Uuid) -> Result<&btleplug::api::Characteristic, Error> {
        self.characteristics
            .get(wanted)
            .ok_or_else(|| Error::NoSuchCharacteristic(short(wanted)))
    }

    /// What a characteristic allows, from the survey.
    fn properties_of(&self, wanted: &Uuid) -> Option<Properties> {
        self.discovered
            .iter()
            .find(|characteristic| characteristic.uuid == *wanted)
            .map(|characteristic| characteristic.properties)
    }

    /// The device's name, once connected.
    pub async fn name(&self) -> Option<String> {
        let peripheral = self.peripheral.as_ref()?;
        let properties = peripheral.properties().await.ok()??;
        properties.local_name.or(properties.advertisement_name)
    }

    /// The stack's handle for the connected device.
    pub fn id(&self) -> Option<String> {
        self.peripheral
            .as_ref()
            .map(|peripheral| format!("{:?}", peripheral.id()))
    }
}

/// Fold one set of advertisement properties into a sighting.
fn sighting(id: &str, properties: &PeripheralProperties) -> Sighting {
    let name = properties
        .local_name
        .clone()
        .or_else(|| properties.advertisement_name.clone());
    Sighting {
        interesting: looks_like_a_charger(name.as_deref()),
        name,
        id: id.to_string(),
        rssi: properties.rssi,
        services: properties.services.iter().map(short).collect(),
        manufacturer: properties
            .manufacturer_data
            .iter()
            .map(|(company, data)| (*company, data.clone()))
            .collect(),
    }
}

/// Translate the stack's property flags into ours.
fn properties(flags: CharPropFlags) -> Properties {
    Properties {
        read: flags.contains(CharPropFlags::READ),
        write: flags.contains(CharPropFlags::WRITE),
        write_without_response: flags.contains(CharPropFlags::WRITE_WITHOUT_RESPONSE),
        notify: flags.contains(CharPropFlags::NOTIFY),
        indicate: flags.contains(CharPropFlags::INDICATE),
    }
}

impl Link for HostLink {
    type Error = Error;

    async fn connect(&mut self) -> Result<(), Self::Error> {
        let peripheral = self.find().await?;

        if !peripheral.is_connected().await? {
            tokio::time::timeout(CONNECT_TIMEOUT, peripheral.connect())
                .await
                .map_err(|_| Error::Radio("connecting timed out".to_string()))??;
        }

        tokio::time::timeout(DISCOVER_TIMEOUT, peripheral.discover_services())
            .await
            .map_err(|_| Error::Radio("service discovery timed out".to_string()))??;

        self.characteristics.clear();
        self.discovered.clear();
        for characteristic in peripheral.characteristics() {
            self.discovered.push(Characteristic {
                service: characteristic.service_uuid,
                uuid: characteristic.uuid,
                properties: properties(characteristic.properties),
            });
            self.characteristics
                .insert(characteristic.uuid, characteristic);
        }
        self.discovered
            .sort_by_key(|characteristic| (characteristic.service, characteristic.uuid));

        // Taken before anything subscribes, or the first replies are lost. One
        // stream carries every characteristic.
        self.notifications = Some(peripheral.notifications().await?);
        self.opened = Some(Instant::now());
        self.peripheral = Some(peripheral);
        Ok(())
    }

    async fn disconnect(&mut self) -> Result<(), Self::Error> {
        self.notifications = None;
        self.characteristics.clear();
        self.discovered.clear();
        self.opened = None;
        if let Some(peripheral) = self.peripheral.take() {
            peripheral.disconnect().await?;
        }
        Ok(())
    }

    fn survey(&self) -> &[Characteristic] {
        &self.discovered
    }

    async fn subscribe_all(&mut self) -> Result<Vec<Uuid>, Self::Error> {
        let Some(peripheral) = &self.peripheral else {
            return Err(Error::NotConnected);
        };
        let mut subscribed = Vec::new();
        for characteristic in &self.discovered {
            if !characteristic.properties.pushes() {
                continue;
            }
            let Some(target) = self.characteristics.get(&characteristic.uuid) else {
                continue;
            };
            match peripheral.subscribe(target).await {
                Ok(()) => subscribed.push(characteristic.uuid),
                // Worth reporting, not worth aborting over: a characteristic
                // that advertises notify and then refuses is a fact about the
                // device, and the other characteristics may still carry what
                // we came for.
                Err(error) => {
                    eprintln!(
                        "  note: {} advertises {} but refused to subscribe: {error}",
                        short(&characteristic.uuid),
                        characteristic.properties.flags()
                    );
                }
            }
        }
        Ok(subscribed)
    }

    async fn read(&mut self, characteristic: &Uuid) -> Result<Vec<u8>, Self::Error> {
        let Some(peripheral) = &self.peripheral else {
            return Err(Error::NotConnected);
        };
        if let Some(allows) = self.properties_of(characteristic) {
            if !allows.read {
                return Err(Error::NotAllowed {
                    characteristic: short(characteristic),
                    operation: "reading",
                    allows: allows.flags(),
                });
            }
        }
        let target = self.characteristic(characteristic)?;
        let value = peripheral.read(target).await?;
        if self.trace {
            println!("  <= {:<8} {}", short(characteristic), crate::hex(&value));
        }
        Ok(value)
    }

    async fn write(&mut self, characteristic: &Uuid, data: &[u8]) -> Result<(), Self::Error> {
        let Some(peripheral) = &self.peripheral else {
            return Err(Error::NotConnected);
        };
        let allows = self.properties_of(characteristic);
        if let Some(allows) = allows {
            if !allows.writable() {
                return Err(Error::NotAllowed {
                    characteristic: short(characteristic),
                    operation: "writing",
                    allows: allows.flags(),
                });
            }
        }
        // With response where the characteristic allows it, because an ATT
        // error is the clearest signal that a guessed command was wrong.
        // Without it the write silently succeeds and the silence afterwards
        // looks like the command was accepted and did nothing.
        let kind = match allows {
            Some(allows) if self.force_no_response && allows.write_without_response => {
                WriteType::WithoutResponse
            }
            Some(allows) if !allows.write && allows.write_without_response => {
                WriteType::WithoutResponse
            }
            _ => WriteType::WithResponse,
        };
        let target = self.characteristic(characteristic)?;
        if self.trace {
            println!("  => {:<8} {}", short(characteristic), crate::hex(data));
        }
        peripheral.write(target, data, kind).await?;
        Ok(())
    }

    async fn next(&mut self, timeout: Duration) -> Result<Option<Notification>, Self::Error> {
        let opened = self.opened.ok_or(Error::NotConnected)?;
        let Some(stream) = self.notifications.as_mut() else {
            return Err(Error::NotConnected);
        };
        let Ok(pushed) = tokio::time::timeout(timeout, stream.next()).await else {
            return Ok(None);
        };
        let Some(value) = pushed else {
            return Err(Error::StreamEnded);
        };
        if self.trace {
            println!(
                "  <- {:<8} {}",
                short(&value.uuid),
                crate::hex(&value.value)
            );
        }
        Ok(Some(Notification {
            characteristic: value.uuid,
            value: value.value,
            at: opened.elapsed(),
        }))
    }

    async fn connected(&self) -> bool {
        match &self.peripheral {
            Some(peripheral) => peripheral.is_connected().await.unwrap_or(false),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charger_names_are_recognised_case_insensitively() {
        assert!(looks_like_a_charger(Some("X1 Ultra Ae263")));
        assert!(looks_like_a_charger(Some("OVONIC-X1")));
        assert!(!looks_like_a_charger(Some("Keychron K2 Pro")));
        assert!(!looks_like_a_charger(None));
        // The generic Bluetooth module names are deliberately gone. They
        // earned their place while the charger's own name was unknown and
        // anything might have been it; they are false positives now.
        assert!(!looks_like_a_charger(Some("BT05")));
        assert!(!looks_like_a_charger(Some("JDY-08")));
    }

    #[test]
    fn a_better_name_match_outranks_a_vaguer_one() {
        let precise = match_rank(Some("X1 Ultra Ae263")).unwrap();
        let vague = match_rank(Some("Some Other Charger")).unwrap();
        assert!(
            precise < vague,
            "X1 Ultra ranked {precise} against {vague} for a generic charger"
        );
        assert_eq!(match_rank(Some("Keychron K2 Pro")), None);
    }

    #[test]
    fn a_scan_that_saw_nothing_blames_permissions_rather_than_the_charger() {
        let quiet = Error::NotFound {
            wanted: "a charger".to_string(),
            seen: 0,
        };
        assert!(quiet.to_string().contains(NOTHING_SEEN));
        let busy = Error::NotFound {
            wanted: "a charger".to_string(),
            seen: 12,
        };
        assert!(!busy.to_string().contains(NOTHING_SEEN));
        assert!(busy.to_string().contains("12 devices"));
    }
}
