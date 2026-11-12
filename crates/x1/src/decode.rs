//! Turn frames into [`Snapshot`]s, given a field map.
//!
//! The map is data, not code. That is the whole design: the Ovonic's layout is
//! being worked out from captures, so it has to be editable without touching
//! the decoder, and a correction has to be one line in a table rather than a
//! rewrite. [`Profile`] is that table.
//!
//! Two ways to get one. [`Profile::x1_ultra`] is the committed map, built up as
//! captures confirm each field; see `docs/protocol.md` for what is confirmed
//! and what is still a guess. [`infer`] builds a provisional map from an
//! [`Analysis`] on the spot, which is what makes the first session useful: plug
//! a pack in, watch, and the cell voltages appear with no map at all.
//!
//! An inferred map is always labelled as inferred, everywhere it reaches a
//! human. A guess that prints like a measurement is worse than no reading.

use chargedeck_ble::Uuid;

use crate::analyze::{Analysis, Endian, Field, Meaning};
use crate::frame::{Checksum, Framer, Framing};
use crate::telemetry::{Activity, Chemistry, Snapshot, MAX_CELLS};

/// What to multiply a raw value by to reach the canonical unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scale {
    /// Already in the canonical unit.
    One,
    /// Tenths, so multiply by ten.
    Deci,
    /// Hundredths, so multiply by a hundred.
    Centi,
    /// Thousandths, so multiply by a thousand.
    Milli,
}

impl Scale {
    /// Apply the scale.
    pub fn apply(self, value: i64) -> i64 {
        match self {
            Scale::One => value,
            Scale::Deci => value * 10,
            Scale::Centi => value * 100,
            Scale::Milli => value * 1_000,
        }
    }
}

/// One value's place in a frame, and what it is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scalar {
    /// Where it is and how wide.
    pub field: Field,
    /// What unit it is in, relative to the canonical one.
    pub scale: Scale,
    /// Whether it is two's complement, as a current that can run either way is.
    pub signed: bool,
}

impl Scalar {
    /// An unsigned value already in the canonical unit.
    pub fn plain(at: usize, width: usize, endian: Endian) -> Self {
        Self {
            field: Field { at, width, endian },
            scale: Scale::One,
            signed: false,
        }
    }

    /// Read and scale it.
    pub fn read(&self, frame: &[u8]) -> Option<i64> {
        let raw = self.field.read(frame)?;
        let value = if self.signed {
            match self.field.width {
                1 => i64::from(raw as u8 as i8),
                2 => i64::from(raw as u16 as i16),
                _ => i64::from(raw as i32),
            }
        } else {
            i64::from(raw)
        };
        Some(self.scale.apply(value))
    }
}

/// Where a run of per cell values sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellMap {
    /// Where the first one is.
    pub at: usize,
    /// How many are in the frame, which is not how many a pack has.
    pub slots: usize,
    /// How wide each one is.
    pub width: usize,
    /// How they are laid out.
    pub endian: Endian,
    /// What unit they are in.
    pub scale: Scale,
}

impl CellMap {
    /// Read the run, dropping the empty slots at the end.
    ///
    /// A six slot block on a four cell pack reports two zeroes, and reporting
    /// those as two dead cells would put a fault on screen that is not there.
    /// Trailing zeroes go; a zero between two live cells stays, because that
    /// one is real news.
    pub fn read(&self, frame: &[u8]) -> Vec<u32> {
        let mut values: Vec<u32> = (0..self.slots)
            .filter_map(|slot| {
                Scalar {
                    field: Field {
                        at: self.at + slot * self.width,
                        width: self.width,
                        endian: self.endian,
                    },
                    scale: self.scale,
                    signed: false,
                }
                .read(frame)
            })
            .map(|value| value.max(0) as u32)
            .collect();
        while values.last() == Some(&0) {
            values.pop();
        }
        values
    }
}

/// How one message type lays out one channel.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FieldMap {
    /// Which channel this message is about, counting from one.
    pub channel: u8,
    /// Pack voltage, canonically millivolts.
    pub pack_mv: Option<Scalar>,
    /// Current, canonically milliamps.
    pub current_ma: Option<Scalar>,
    /// Per cell voltages, canonically millivolts.
    pub cells_mv: Option<CellMap>,
    /// Charge this run, canonically milliamp hours.
    pub charge_mah: Option<Scalar>,
    /// Per cell resistance, canonically milliohms.
    pub resistance_mohm: Option<CellMap>,
    /// Elapsed time, canonically seconds.
    pub elapsed_s: Option<Scalar>,
    /// Pack temperature, canonically tenths of a degree.
    pub temp_dc: Option<Scalar>,
    /// Input voltage, canonically millivolts.
    pub input_mv: Option<Scalar>,
    /// Internal temperature, canonically tenths of a degree.
    pub internal_dc: Option<Scalar>,
    /// State of charge, canonically whole percent.
    pub soc_percent: Option<Scalar>,
    /// Configured cell count.
    pub set_cells: Option<Scalar>,
    /// Target voltage, canonically millivolts.
    pub target_mv: Option<Scalar>,
    /// Target current, canonically milliamps.
    pub target_ma: Option<Scalar>,
    /// Where the chemistry code is, and what its values mean.
    pub chemistry: Option<(Field, &'static [(u8, Chemistry)])>,
    /// Where the state code is, and what its values mean.
    pub activity: Option<(Field, &'static [(u8, Activity)])>,
    /// Offsets worth logging that nothing is known about.
    pub unexplained: Vec<Field>,
}

/// One message type, and how to read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// The opcode that identifies it, where it has one.
    pub opcode: Option<u8>,
    /// How long the frame is, which is half of its identity.
    pub len: usize,
    /// Where its values are.
    pub map: FieldMap,
    /// Whether this map was worked out on the spot rather than committed.
    pub inferred: bool,
}

/// Everything needed to read one charger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// What it is called in reports.
    pub name: &'static str,
    /// Which characteristic the status arrives on, where it is known.
    pub notify: Option<Uuid>,
    /// Which characteristic commands go to, where it is known.
    pub write: Option<Uuid>,
    /// How frames are delimited.
    pub framing: Framing,
    /// How they are checked, where that is known.
    pub checksum: Option<Checksum>,
    /// How many leading bytes the check does not cover.
    pub skip: usize,
    /// The message types.
    pub messages: Vec<Message>,
}

impl Profile {
    /// The committed map for the Ovonic X1 Ultra.
    ///
    /// Empty of messages on purpose. Nothing about this charger's wire format
    /// is confirmed yet, and a speculative entry here would be indistinguishable
    /// from a measured one the moment anybody else read the file. Entries go in
    /// as captures confirm them, each one recorded in `docs/protocol.md` with
    /// the capture that proves it.
    ///
    /// Until then `chargedeck watch` runs on an inferred map, which says so on
    /// every line.
    pub fn x1_ultra() -> Self {
        Self {
            name: "Ovonic X1 Ultra",
            notify: None,
            write: None,
            // One frame per notification until framing says otherwise. This is
            // the right default rather than a lazy one: BLE already delivers
            // whole ATT packets, and inventing a sync pattern we have not seen
            // would split real frames in the wrong places.
            framing: Framing {
                sync: Vec::new(),
                length: None,
                trailer: 0,
            },
            checksum: None,
            skip: 0,
            messages: Vec::new(),
        }
    }

    /// Whether this profile can decode anything at all.
    pub fn is_blank(&self) -> bool {
        self.messages.is_empty()
    }

    /// The message that matches a frame, if any.
    fn message_for(&self, frame: &[u8]) -> Option<&Message> {
        self.messages.iter().find(|message| {
            message.len == frame.len()
                && match message.opcode {
                    Some(opcode) => frame.first() == Some(&opcode),
                    None => true,
                }
        })
    }

    /// Add or replace a message, keyed on opcode and length.
    pub fn with_message(mut self, message: Message) -> Self {
        self.messages
            .retain(|existing| (existing.opcode, existing.len) != (message.opcode, message.len));
        self.messages.push(message);
        self
    }
}

/// What came out of one frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reading {
    /// A frame that matched a message and decoded.
    Decoded {
        /// What it said.
        ///
        /// Boxed because a snapshot is large next to the bytes of a frame that
        /// did not decode, and on an undocumented protocol most frames are
        /// that second kind.
        snapshot: Box<Snapshot>,
        /// Whether the map used was worked out on the spot.
        inferred: bool,
        /// Whether the frame's own check verified, where there is one.
        checked: Option<bool>,
    },
    /// A frame that matched nothing.
    ///
    /// Carried rather than dropped, because on an undocumented protocol the
    /// frames that do not decode are the whole remaining job.
    Unknown {
        /// Which characteristic it arrived on.
        characteristic: Uuid,
        /// The bytes.
        bytes: Vec<u8>,
        /// Whether its check verified, where there is one.
        checked: Option<bool>,
    },
}

/// Reads frames off a link and applies a profile to them.
#[derive(Debug)]
pub struct Decoder {
    profile: Profile,
    framer: Framer,
}

impl Decoder {
    /// A decoder for a profile.
    pub fn new(profile: Profile) -> Self {
        let framer = Framer::new(profile.framing.clone(), profile.checksum, profile.skip);
        Self { profile, framer }
    }

    /// Which profile is in use.
    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    /// Swap the profile, keeping the buffered bytes.
    ///
    /// This is how `watch` upgrades from nothing to an inferred map partway
    /// through a run, once enough frames have arrived to analyse.
    pub fn adopt(&mut self, profile: Profile) {
        self.framer = Framer::new(profile.framing.clone(), profile.checksum, profile.skip);
        self.profile = profile;
    }

    /// Feed one notification in and take out whatever it said.
    pub fn push(&mut self, characteristic: Uuid, bytes: &[u8]) -> Vec<Reading> {
        // With no sync pattern a notification is a frame, so skip the framer
        // rather than have it wait forever for a boundary that never comes.
        if self.profile.framing.sync.is_empty() {
            let checked = self
                .profile
                .checksum
                .map(|checksum| checksum.verify(bytes, self.profile.skip));
            return vec![self.read(characteristic, bytes.to_vec(), checked)];
        }
        self.framer
            .push(bytes)
            .into_iter()
            .map(|frame| self.read(characteristic, frame.bytes, frame.checked))
            .collect()
    }

    /// Apply the profile to one frame.
    fn read(&self, characteristic: Uuid, bytes: Vec<u8>, checked: Option<bool>) -> Reading {
        let Some(message) = self.profile.message_for(&bytes) else {
            return Reading::Unknown {
                characteristic,
                bytes,
                checked,
            };
        };
        Reading::Decoded {
            snapshot: Box::new(apply(&message.map, &bytes)),
            inferred: message.inferred,
            checked,
        }
    }
}

/// Read one frame through one field map.
pub fn apply(map: &FieldMap, frame: &[u8]) -> Snapshot {
    let mut snapshot = Snapshot::new();
    let index = usize::from(map.channel.saturating_sub(1)).min(snapshot.channels.len() - 1);
    let channel = &mut snapshot.channels[index];

    channel.pack_mv = map
        .pack_mv
        .and_then(|scalar| scalar.read(frame))
        .map(|value| value.max(0) as u32);
    channel.current_ma = map
        .current_ma
        .and_then(|scalar| scalar.read(frame))
        .map(|value| value as i32);
    channel.cells_mv = map
        .cells_mv
        .map(|cells| cells.read(frame))
        .unwrap_or_default();
    channel.charge_mah = map
        .charge_mah
        .and_then(|scalar| scalar.read(frame))
        .map(|value| value.max(0) as u32);
    channel.resistance_mohm = map
        .resistance_mohm
        .map(|cells| cells.read(frame))
        .unwrap_or_default();
    channel.elapsed_s = map
        .elapsed_s
        .and_then(|scalar| scalar.read(frame))
        .map(|value| value.max(0) as u32);
    channel.temp_dc = map
        .temp_dc
        .and_then(|scalar| scalar.read(frame))
        .map(|value| value.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16);
    channel.soc_percent = map
        .soc_percent
        .and_then(|scalar| scalar.read(frame))
        .map(|value| value.clamp(0, 100) as u8);
    channel.set_cells = map
        .set_cells
        .and_then(|scalar| scalar.read(frame))
        .map(|value| value.clamp(0, i64::from(u8::MAX)) as u8);
    channel.target_mv = map
        .target_mv
        .and_then(|scalar| scalar.read(frame))
        .map(|value| value.max(0) as u32);
    channel.target_ma = map
        .target_ma
        .and_then(|scalar| scalar.read(frame))
        .map(|value| value.max(0) as u32);
    channel.chemistry = match map.chemistry {
        Some((field, table)) => match field.read(frame) {
            Some(raw) => {
                let code = raw as u8;
                table
                    .iter()
                    .find(|(candidate, _)| *candidate == code)
                    .map_or(Chemistry::Code(code), |(_, chemistry)| *chemistry)
            }
            None => Chemistry::Unknown,
        },
        None => Chemistry::Unknown,
    };
    channel.activity = match map.activity {
        Some((field, table)) => match field.read(frame) {
            Some(raw) => {
                let code = raw as u8;
                table
                    .iter()
                    .find(|(candidate, _)| *candidate == code)
                    .map_or(Activity::Code(code), |(_, activity)| *activity)
            }
            None => Activity::Unknown,
        },
        None => Activity::Unknown,
    };

    snapshot.input_mv = map
        .input_mv
        .and_then(|scalar| scalar.read(frame))
        .map(|value| value.max(0) as u32);
    snapshot.internal_dc = map
        .internal_dc
        .and_then(|scalar| scalar.read(frame))
        .map(|value| value.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16);
    snapshot.unexplained = map
        .unexplained
        .iter()
        .filter_map(|field| field.read(frame).map(|value| (field.label(), value)))
        .collect();

    snapshot
}

/// Build a provisional field map from an analysis.
///
/// Deliberately conservative. Only two things are taken: the longest run of
/// cell voltages, which is the one finding in a charger capture strong enough
/// to stand on its own, and a counter that moves at about a second per second.
/// Everything else in a charger frame has several readings that all fit, and
/// picking one of those at random produces a plausible number that is wrong,
/// which is the worst possible output.
///
/// Returns nothing when the evidence does not reach that bar.
pub fn infer(analysis: &Analysis, opcode: Option<u8>, len: usize) -> Option<Message> {
    let block = analysis.cell_blocks.first()?;
    if block.cells < 2 {
        return None;
    }

    let elapsed = analysis
        .fields
        .iter()
        .filter(|behaviour| {
            behaviour.meanings.contains(&Meaning::SecondsCounter)
                // Not inside the cell block: a cell voltage climbing steadily
                // under charge also looks like a counter, and claiming a cell
                // is a clock would be worse than leaving the clock out.
                && (behaviour.field.at < block.at
                    || behaviour.field.at >= block.at + block.cells * 2)
        })
        .min_by_key(|behaviour| (behaviour.field.at, std::cmp::Reverse(behaviour.field.width)))
        .map(|behaviour| Scalar {
            field: behaviour.field,
            scale: Scale::One,
            signed: false,
        });

    Some(Message {
        opcode,
        len,
        inferred: true,
        map: FieldMap {
            channel: 1,
            cells_mv: Some(CellMap {
                at: block.at,
                // Read the whole run the charger reserves, not just the cells
                // this pack has, so the same map still works on a 6S.
                slots: block.cells.clamp(2, MAX_CELLS),
                width: 2,
                endian: block.endian,
                scale: Scale::One,
            }),
            elapsed_s: elapsed,
            ..FieldMap::default()
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyze::{analyse, Group};

    fn uuid() -> Uuid {
        chargedeck_ble::capture::parse_uuid("FFF1").unwrap()
    }

    /// A frame shaped like a plausible charger status, for exercising the
    /// decoder against a known answer.
    fn status(tick: u32) -> Vec<u8> {
        let cells = [3_800 + tick, 3_805 + tick, 3_790 + tick, 3_802 + tick];
        let pack: u32 = cells.iter().sum();
        let mut frame = vec![0x03];
        frame.extend_from_slice(&((pack / 10) as u16).to_le_bytes());
        frame.extend_from_slice(&(-250i16).to_le_bytes());
        for cell in cells {
            frame.extend_from_slice(&(cell as u16).to_le_bytes());
        }
        frame.extend_from_slice(&(tick as u16).to_le_bytes());
        frame
    }

    fn hand_written_map() -> FieldMap {
        FieldMap {
            channel: 2,
            pack_mv: Some(Scalar {
                field: Field {
                    at: 1,
                    width: 2,
                    endian: Endian::Little,
                },
                scale: Scale::Deci,
                signed: false,
            }),
            current_ma: Some(Scalar {
                field: Field {
                    at: 3,
                    width: 2,
                    endian: Endian::Little,
                },
                scale: Scale::Deci,
                signed: true,
            }),
            cells_mv: Some(CellMap {
                at: 5,
                slots: 6,
                width: 2,
                endian: Endian::Little,
                scale: Scale::One,
            }),
            elapsed_s: Some(Scalar::plain(13, 2, Endian::Little)),
            ..FieldMap::default()
        }
    }

    #[test]
    fn a_hand_written_map_reads_a_frame_into_real_units() {
        let snapshot = apply(&hand_written_map(), &status(0));
        // Channel two, because the map said so, and channel one stays empty.
        assert!(snapshot.channels[0].is_empty());
        let channel = &snapshot.channels[1];
        assert_eq!(channel.index, 2);
        assert_eq!(channel.pack_mv, Some(15_190));
        assert_eq!(channel.current_ma, Some(-2_500));
        assert_eq!(channel.cells_mv, vec![3_800, 3_805, 3_790, 3_802]);
        assert_eq!(channel.cell_spread_mv(), Some(15));
        assert_eq!(channel.elapsed_s, Some(0));
    }

    #[test]
    fn empty_cell_slots_are_dropped_rather_than_reported_as_dead_cells() {
        let cells = CellMap {
            at: 0,
            slots: 6,
            width: 2,
            endian: Endian::Little,
            scale: Scale::One,
        };
        let mut frame = Vec::new();
        for value in [3_800u16, 3_810, 0, 0, 0, 0] {
            frame.extend_from_slice(&value.to_le_bytes());
        }
        assert_eq!(cells.read(&frame), vec![3_800, 3_810]);
    }

    #[test]
    fn a_zero_between_two_live_cells_is_kept_because_it_is_news() {
        let cells = CellMap {
            at: 0,
            slots: 4,
            width: 2,
            endian: Endian::Little,
            scale: Scale::One,
        };
        let mut frame = Vec::new();
        for value in [3_800u16, 0, 3_790, 0] {
            frame.extend_from_slice(&value.to_le_bytes());
        }
        assert_eq!(cells.read(&frame), vec![3_800, 0, 3_790]);
    }

    #[test]
    fn a_blank_profile_reports_frames_rather_than_swallowing_them() {
        let mut decoder = Decoder::new(Profile::x1_ultra());
        assert!(decoder.profile().is_blank());
        let readings = decoder.push(uuid(), &status(0));
        assert_eq!(readings.len(), 1);
        assert!(matches!(readings[0], Reading::Unknown { .. }));
    }

    #[test]
    fn an_inferred_map_finds_the_cells_with_no_prior_knowledge() {
        let frames: Vec<Vec<u8>> = (0..60).map(status).collect();
        let group = Group {
            characteristic: "FFF1".to_string(),
            len: frames[0].len(),
            opcode: Some(0x03),
            frames: frames.clone(),
        };
        let message = infer(&analyse(&group), Some(0x03), frames[0].len())
            .expect("nothing was inferred from a capture with four cells in it");
        assert!(message.inferred);

        let mut decoder = Decoder::new(Profile::x1_ultra().with_message(message));
        let readings = decoder.push(uuid(), &status(7));
        match &readings[0] {
            Reading::Decoded {
                snapshot, inferred, ..
            } => {
                assert!(inferred, "an inferred reading must say so");
                assert_eq!(
                    snapshot.channels[0].cells_mv,
                    vec![3_807, 3_812, 3_797, 3_809]
                );
                assert_eq!(snapshot.channels[0].elapsed_s, Some(7));
            }
            other => panic!("expected a decoded reading, got {other:?}"),
        }
    }

    #[test]
    fn nothing_is_inferred_from_a_capture_with_no_pack_on_it() {
        let group = Group {
            characteristic: "FFF1".to_string(),
            len: 6,
            opcode: Some(0x03),
            frames: vec![vec![0x03, 0x00, 0x00, 0x00, 0x00, 0x00]; 40],
        };
        assert!(infer(&analyse(&group), Some(0x03), 6).is_none());
    }

    #[test]
    fn a_later_map_replaces_an_earlier_one_for_the_same_message() {
        let profile = Profile::x1_ultra()
            .with_message(Message {
                opcode: Some(0x03),
                len: 15,
                map: FieldMap::default(),
                inferred: true,
            })
            .with_message(Message {
                opcode: Some(0x03),
                len: 15,
                map: hand_written_map(),
                inferred: false,
            });
        assert_eq!(profile.messages.len(), 1);
        assert!(!profile.messages[0].inferred);
    }

    #[test]
    fn scaling_reaches_the_canonical_unit() {
        assert_eq!(Scale::One.apply(1_234), 1_234);
        assert_eq!(Scale::Deci.apply(151), 1_510);
        assert_eq!(Scale::Centi.apply(151), 15_100);
        assert_eq!(Scale::Milli.apply(16), 16_000);
    }
}
