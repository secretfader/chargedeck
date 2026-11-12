//! Work out what the bytes mean, from a pile of frames that all look alike.
//!
//! This is the part that does the real work right now, because the Ovonic's
//! protocol is published nowhere. Point it at a capture and it says which
//! offsets never change, which ones move, and which ones read as a physical
//! quantity a charger would have. That turns an afternoon of staring at hex
//! into a field map, and the field map is all [`crate::decode`] needs.
//!
//! # Why plausibility beats cleverness here
//!
//! A charger is a generous target. Lithium cell voltages live in a narrow band
//! and nothing else on the board does, so a pair of bytes reading 3.2 to 4.2
//! volts in every frame of a long capture is a cell voltage and very little
//! else. Six such pairs in a row are the balance leads. A counter that never
//! decreases across twenty minutes is elapsed time or accumulated charge, and
//! which one it is falls out of the rate. None of that needs the vendor's app
//! decompiled.
//!
//! What it cannot do is tell apart two fields that happen to agree for the
//! whole capture, which is why every answer carries the evidence that produced
//! it rather than just a verdict. A field that was constant because nothing
//! was plugged in looks certain and means nothing.

use std::collections::BTreeMap;

use crate::telemetry::MAX_CELLS;

/// How a multi byte field is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Endian {
    /// Least significant byte first, which this class of hardware usually uses.
    Little,
    /// Most significant byte first.
    Big,
}

impl std::fmt::Display for Endian {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Endian::Little => write!(f, "le"),
            Endian::Big => write!(f, "be"),
        }
    }
}

/// A candidate field: somewhere in the frame, read a particular way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Field {
    /// Offset from the start of the frame.
    pub at: usize,
    /// How many bytes wide.
    pub width: usize,
    /// Which way round.
    pub endian: Endian,
}

impl Field {
    /// Read this field out of a frame.
    pub fn read(&self, frame: &[u8]) -> Option<u32> {
        let bytes = frame.get(self.at..self.at + self.width)?;
        let mut value = 0u32;
        match self.endian {
            Endian::Little => {
                for (shift, byte) in bytes.iter().enumerate() {
                    value |= u32::from(*byte) << (8 * shift);
                }
            }
            Endian::Big => {
                for byte in bytes {
                    value = (value << 8) | u32::from(*byte);
                }
            }
        }
        Some(value)
    }

    /// The name used in reports, which is also how a field map is written.
    pub fn label(&self) -> String {
        match self.width {
            1 => format!("[{}]", self.at),
            _ => format!(
                "[{}..{}] u{} {}",
                self.at,
                self.at + self.width,
                self.width * 8,
                self.endian
            ),
        }
    }
}

/// What a field might be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Meaning {
    /// A lithium cell voltage in millivolts.
    CellMillivolts,
    /// A pack voltage in millivolts.
    PackMillivolts,
    /// A pack voltage in hundredths of a volt.
    PackCentivolts,
    /// A current in milliamps, within this charger's 16 A ceiling.
    CurrentMilliamps,
    /// A current in hundredths of an amp.
    CurrentCentiamps,
    /// Accumulated charge in milliamp hours.
    ChargeMilliampHours,
    /// A temperature in degrees Celsius.
    DegreesCelsius,
    /// A temperature in tenths of a degree.
    DeciCelsius,
    /// An internal resistance in milliohms.
    Milliohms,
    /// A counter that never went backwards, at roughly one per second.
    SecondsCounter,
    /// A counter that never went backwards, at some other rate.
    Counter,
    /// A small set of values, which is what a state machine looks like.
    StateCode,
    /// A state of charge, as whole percent.
    StateOfCharge,
    /// Power in watts, under this charger's 700 W ceiling.
    Watts,
    /// Power in tenths of a watt.
    DeciWatts,
    /// A difference between the highest and lowest cell, in millivolts.
    CellDelta,
}

impl std::fmt::Display for Meaning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Meaning::CellMillivolts => "cell voltage, mV",
            Meaning::PackMillivolts => "pack voltage, mV",
            Meaning::PackCentivolts => "pack voltage, cV",
            Meaning::CurrentMilliamps => "current, mA",
            Meaning::CurrentCentiamps => "current, cA",
            Meaning::ChargeMilliampHours => "charge, mAh",
            Meaning::DegreesCelsius => "temperature, C",
            Meaning::DeciCelsius => "temperature, tenths of C",
            Meaning::Milliohms => "resistance, mOhm",
            Meaning::SecondsCounter => "elapsed seconds",
            Meaning::Counter => "a counter",
            Meaning::StateCode => "a state code",
            Meaning::StateOfCharge => "state of charge, %",
            Meaning::Watts => "power, W",
            Meaning::DeciWatts => "power, tenths of W",
            Meaning::CellDelta => "cell difference, mV",
        };
        write!(f, "{text}")
    }
}

/// What one field did across a capture.
#[derive(Debug, Clone)]
pub struct Behaviour {
    /// Which field.
    pub field: Field,
    /// Its lowest value.
    pub low: u32,
    /// Its highest value.
    pub high: u32,
    /// How many different values it took.
    pub distinct: usize,
    /// Whether it never decreased from one frame to the next.
    pub monotonic: bool,
    /// What it might be, best supported first.
    pub meanings: Vec<Meaning>,
}

impl Behaviour {
    /// Whether this field said the same thing all capture.
    ///
    /// A constant field is not evidence of nothing: a frame full of constants
    /// usually means the capture was taken with nothing plugged in, which is
    /// worth knowing before drawing any conclusions from the rest of it.
    pub fn constant(&self) -> bool {
        self.distinct <= 1
    }
}

/// A run of adjacent fields that all read as cell voltages.
///
/// The strongest single signal in a charger capture. Six two byte values in a
/// row, every one of them between three and four and a bit volts, is the
/// balance lead block and is not a coincidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellBlock {
    /// Where the first cell sits.
    pub at: usize,
    /// How many cells, which is also the pack's cell count.
    pub cells: usize,
    /// How the values are laid out.
    pub endian: Endian,
    /// The lowest cell voltage seen anywhere in the block.
    pub low_mv: u32,
    /// The highest.
    pub high_mv: u32,
}

/// Frames that share a characteristic, a length and an opcode.
///
/// Grouped because a field map only means anything within one message type.
/// Mixing two message types and averaging over them is how an analysis comes
/// back confident and wrong.
#[derive(Debug, Clone)]
pub struct Group {
    /// Which characteristic they arrived on.
    pub characteristic: String,
    /// How long each one is.
    pub len: usize,
    /// The byte being treated as the message type, where there is one.
    pub opcode: Option<u8>,
    /// The frames themselves.
    pub frames: Vec<Vec<u8>>,
}

impl Group {
    /// A one line name for reports.
    pub fn name(&self) -> String {
        match self.opcode {
            Some(opcode) => format!(
                "{} len {} opcode {:#04X}",
                self.characteristic, self.len, opcode
            ),
            None => format!("{} len {}", self.characteristic, self.len),
        }
    }
}

/// Sort frames into groups by characteristic, length and opcode.
///
/// `opcode_at` is where the message type is believed to live, which comes out
/// of the framing guess. Pass `None` to group on length alone.
pub fn group(frames: &[(String, Vec<u8>)], opcode_at: Option<usize>) -> Vec<Group> {
    let mut groups: BTreeMap<(String, usize, Option<u8>), Vec<Vec<u8>>> = BTreeMap::new();
    for (characteristic, bytes) in frames {
        let opcode = opcode_at.and_then(|at| bytes.get(at).copied());
        groups
            .entry((characteristic.clone(), bytes.len(), opcode))
            .or_default()
            .push(bytes.clone());
    }
    let mut out: Vec<Group> = groups
        .into_iter()
        .map(|((characteristic, len, opcode), frames)| Group {
            characteristic,
            len,
            opcode,
            frames,
        })
        .collect();
    // Commonest first, because the status push that arrives twice a second is
    // the one worth decoding and the one off handshake reply is not.
    out.sort_by_key(|group| std::cmp::Reverse(group.frames.len()));
    out
}

/// Plausible ranges, in the field's own units.
///
/// Every bound is a physical fact about this charger rather than a guess: 1S
/// to 6S lithium, 16 A, 700 W. A reading outside these is not a reading.
mod plausible {
    use super::Meaning;

    /// Whether a value could be this quantity.
    pub fn fits(meaning: Meaning, low: u32, high: u32) -> bool {
        match meaning {
            // A lithium cell under charge. The floor is below the 3.0 V a
            // charger will accept so that a tired pack still matches, and the
            // ceiling is above LiHV's 4.35 V by a little.
            Meaning::CellMillivolts => low >= 2_500 && high <= 4_400,
            // Up to six cells of the above.
            Meaning::PackMillivolts => low >= 2_500 && high <= 26_400,
            Meaning::PackCentivolts => low >= 250 && high <= 2_640,
            // The specification says 16 A.
            Meaning::CurrentMilliamps => high <= 17_000,
            Meaning::CurrentCentiamps => high <= 1_700,
            // Nothing in this hobby holds 30 Ah.
            Meaning::ChargeMilliampHours => high <= 30_000,
            Meaning::DegreesCelsius => high <= 100,
            Meaning::DeciCelsius => high <= 1_000,
            // Cell resistance the app reports, in milliohms. A healthy pack is
            // single digits and a dead one is tens.
            Meaning::Milliohms => high <= 500,
            // The app shows this as a dial from 0 to 100.
            Meaning::StateOfCharge => high <= 100,
            // The specification says 700 W on DC.
            Meaning::Watts => high <= 700,
            Meaning::DeciWatts => high <= 7_000,
            // The app shows this as Voltage Difference in millivolts. A pack
            // past half a volt of spread is beyond anything a charger reports
            // as a number rather than an alarm.
            Meaning::CellDelta => high <= 500,
            Meaning::SecondsCounter | Meaning::Counter | Meaning::StateCode => true,
        }
    }
}

/// What share of a counter's steps must be the same size for it to be a clock.
///
/// Nine in ten. A charger pushing faster than once a second repeats a value
/// and then jumps, which fails this, so a clock will sometimes be missed. That
/// is the right way round to be wrong: a missed field is an entry left for a
/// human to fill in, while a voltage mislabelled as a clock is a wrong number
/// that reads like a right one.
const REGULARITY: f64 = 0.9;

/// What share of consecutive steps are the commonest step size.
fn step_consistency(values: &[u32]) -> f64 {
    if values.len() < 3 {
        return 0.0;
    }
    let mut counts: BTreeMap<u32, usize> = BTreeMap::new();
    for pair in values.windows(2) {
        *counts.entry(pair[1].saturating_sub(pair[0])).or_default() += 1;
    }
    let steps = values.len() - 1;
    counts
        .values()
        .max()
        .map_or(0.0, |commonest| *commonest as f64 / steps as f64)
}

/// How many frames must agree before a plausible range counts for anything.
///
/// Nine in ten, not all of them. One frame in a long capture arriving while a
/// value is being updated, or with a field not yet populated, should not throw
/// away a correct identification.
const AGREEMENT: f64 = 0.9;

/// What one field did, and what it might be.
fn behaviour(field: Field, frames: &[Vec<u8>]) -> Option<Behaviour> {
    let values: Vec<u32> = frames
        .iter()
        .filter_map(|frame| field.read(frame))
        .collect();
    if values.len() < 2 {
        return None;
    }

    let low = *values.iter().min()?;
    let high = *values.iter().max()?;
    let distinct = values
        .iter()
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    let monotonic = values.windows(2).all(|pair| pair[1] >= pair[0]);

    let mut meanings = Vec::new();
    // A counter is identified by how it moves rather than by its range, so it
    // is tested first and separately.
    if monotonic && distinct > 2 {
        let span = u64::from(high - low);
        let steps = values.len() as u64;
        // Roughly one per second, allowing for a capture not sampled once a
        // second, and taking the same step every time. The regularity is what
        // separates a clock from a voltage climbing under charge, which also
        // only ever goes up and also fits any range you care to name. Without
        // it, a pack voltage divided down gets labelled a clock and the first
        // thing anybody reads off the tool is wrong.
        let regular = step_consistency(&values) >= REGULARITY;
        if steps > 0 && span <= steps * 4 && span >= steps / 4 && regular {
            meanings.push(Meaning::SecondsCounter);
        }
        meanings.push(Meaning::Counter);
    }
    if field.width == 1 && distinct <= 6 && high <= 32 {
        meanings.push(Meaning::StateCode);
    }

    let agree = |meaning: Meaning| {
        let fitting = values
            .iter()
            .filter(|value| plausible::fits(meaning, **value, **value))
            .count();
        fitting as f64 >= values.len() as f64 * AGREEMENT
    };

    let candidates: &[Meaning] = match field.width {
        1 => &[
            Meaning::StateOfCharge,
            Meaning::DegreesCelsius,
            Meaning::StateCode,
        ],
        2 => &[
            Meaning::CellMillivolts,
            Meaning::PackCentivolts,
            Meaning::PackMillivolts,
            Meaning::CurrentCentiamps,
            Meaning::Milliohms,
            Meaning::DeciCelsius,
            Meaning::CurrentMilliamps,
            Meaning::ChargeMilliampHours,
            Meaning::CellDelta,
            Meaning::Watts,
            Meaning::DeciWatts,
        ],
        _ => &[Meaning::ChargeMilliampHours, Meaning::Counter],
    };
    for meaning in candidates {
        if !meanings.contains(meaning) && !plausible_constant(*meaning, distinct) && agree(*meaning)
        {
            meanings.push(*meaning);
        }
    }

    Some(Behaviour {
        field,
        low,
        high,
        distinct,
        monotonic,
        meanings,
    })
}

/// Whether a meaning should be withheld because the field never moved.
///
/// A constant pair of bytes reading 4.20 V could be a cell sitting at full
/// charge, or it could be a configuration value, or padding that happens to
/// land in range. Claiming it is a cell voltage on that evidence is how a
/// field map gets a wrong entry that then survives for weeks, so a quantity
/// that is expected to move must have moved.
fn plausible_constant(meaning: Meaning, distinct: usize) -> bool {
    matches!(
        meaning,
        Meaning::CellMillivolts
            | Meaning::PackMillivolts
            | Meaning::PackCentivolts
            | Meaning::CurrentMilliamps
            | Meaning::CurrentCentiamps
    ) && distinct <= 1
}

/// Everything learned about one group of frames.
#[derive(Debug, Clone)]
pub struct Analysis {
    /// Which group.
    pub group: String,
    /// How many frames it was drawn from.
    pub frames: usize,
    /// Offsets that never changed, with the value they held.
    pub constants: Vec<(usize, u8)>,
    /// Fields that moved and read as something, best first.
    pub fields: Vec<Behaviour>,
    /// Runs of adjacent cell voltages.
    pub cell_blocks: Vec<CellBlock>,
}

/// Analyse one group of same shaped frames.
pub fn analyse(group: &Group) -> Analysis {
    let frames = &group.frames;
    let len = group.len;

    let constants = (0..len)
        .filter_map(|at| {
            let first = frames.first()?.get(at).copied()?;
            frames
                .iter()
                .all(|frame| frame.get(at) == Some(&first))
                .then_some((at, first))
        })
        .collect();

    let mut fields: Vec<Behaviour> = Vec::new();
    for width in [1usize, 2, 4] {
        for endian in [Endian::Little, Endian::Big] {
            // A one byte field has no byte order, so only do it once.
            if width == 1 && endian == Endian::Big {
                continue;
            }
            for at in 0..len.saturating_sub(width - 1) {
                let field = Field { at, width, endian };
                if let Some(behaviour) = behaviour(field, frames) {
                    if !behaviour.meanings.is_empty() && !behaviour.constant() {
                        fields.push(behaviour);
                    }
                }
            }
        }
    }
    // Most specific first: a field with one candidate meaning is a better lead
    // than one that could be any of five.
    fields.sort_by_key(|behaviour| (behaviour.meanings.len(), behaviour.field));

    Analysis {
        group: group.name(),
        frames: frames.len(),
        constants,
        cell_blocks: cell_blocks(frames, len),
        fields,
    }
}

/// Find runs of adjacent two byte cell voltages.
fn cell_blocks(frames: &[Vec<u8>], len: usize) -> Vec<CellBlock> {
    let mut blocks: Vec<CellBlock> = Vec::new();
    for endian in [Endian::Little, Endian::Big] {
        let mut at = 0usize;
        while at + 2 <= len {
            let mut cells = 0usize;
            let mut low = u32::MAX;
            let mut high = 0u32;
            while at + (cells + 1) * 2 <= len && cells < MAX_CELLS {
                let field = Field {
                    at: at + cells * 2,
                    width: 2,
                    endian,
                };
                let values: Vec<u32> = frames
                    .iter()
                    .filter_map(|frame| field.read(frame))
                    .collect();
                if values.is_empty() {
                    break;
                }
                let fitting = values
                    .iter()
                    .filter(|value| plausible::fits(Meaning::CellMillivolts, **value, **value))
                    .count();
                if (fitting as f64) < values.len() as f64 * AGREEMENT {
                    break;
                }
                low = low.min(*values.iter().min().unwrap_or(&u32::MAX));
                high = high.max(*values.iter().max().unwrap_or(&0));
                cells += 1;
            }
            // Two is the shortest run worth reporting. A single pair in cell
            // range turns up by chance often enough to be noise; two in a row
            // does not.
            if cells >= 2 {
                blocks.push(CellBlock {
                    at,
                    cells,
                    endian,
                    low_mv: low,
                    high_mv: high,
                });
                at += cells * 2;
            } else {
                at += 1;
            }
        }
    }
    // Longest run first, then earliest, then little endian, which is both a
    // tie break and the likelier layout on this class of hardware.
    blocks.sort_by_key(|block| (std::cmp::Reverse(block.cells), block.at, block.endian));

    // Drop any run that overlaps a better one already kept. A four cell run
    // read little endian from offset five and a four cell run read big endian
    // from offset six are not two findings: the second is the first misread by
    // a byte, and its last cell is made of whatever follows the block.
    let mut kept: Vec<CellBlock> = Vec::new();
    for block in blocks {
        let span = block.at..block.at + block.cells * 2;
        let overlaps = kept.iter().any(|existing| {
            let other = existing.at..existing.at + existing.cells * 2;
            span.start < other.end && other.start < span.end
        });
        if !overlaps {
            kept.push(block);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame shaped like a charger status: opcode, pack voltage in
    /// centivolts, four cells in millivolts, a seconds counter, padding.
    fn status(tick: u32) -> Vec<u8> {
        let cells = [3_800 + tick, 3_805 + tick, 3_790 + tick, 3_802 + tick];
        let pack: u32 = cells.iter().sum::<u32>() / 10;
        let mut frame = vec![0x03];
        frame.extend_from_slice(&(pack as u16).to_le_bytes());
        for cell in cells {
            frame.extend_from_slice(&(cell as u16).to_le_bytes());
        }
        frame.extend_from_slice(&(tick as u16).to_le_bytes());
        frame.extend_from_slice(&[0x00, 0x7E]);
        frame
    }

    fn group_of(count: u32) -> Group {
        Group {
            characteristic: "FFF1".to_string(),
            len: status(0).len(),
            opcode: Some(0x03),
            frames: (0..count).map(status).collect(),
        }
    }

    #[test]
    fn fields_read_both_ways_round() {
        let frame = [0x00, 0x10, 0x2E];
        let little = Field {
            at: 1,
            width: 2,
            endian: Endian::Little,
        };
        let big = Field {
            at: 1,
            width: 2,
            endian: Endian::Big,
        };
        assert_eq!(little.read(&frame), Some(0x2E10));
        assert_eq!(big.read(&frame), Some(0x102E));
        assert_eq!(
            Field {
                at: 2,
                width: 2,
                endian: Endian::Little
            }
            .read(&frame),
            None
        );
    }

    #[test]
    fn a_four_cell_pack_is_found_where_it_sits() {
        let analysis = analyse(&group_of(40));
        let block = analysis
            .cell_blocks
            .first()
            .expect("no cell block was found");
        assert_eq!(block.at, 3);
        assert_eq!(block.cells, 4);
        assert_eq!(block.endian, Endian::Little);
        assert!(block.low_mv >= 3_700 && block.high_mv <= 3_900);
    }

    #[test]
    fn the_seconds_counter_is_recognised_by_how_it_moves() {
        let analysis = analyse(&group_of(60));
        let counter = analysis
            .fields
            .iter()
            .find(|behaviour| {
                behaviour.field.at == 11
                    && behaviour.field.width == 2
                    && behaviour.field.endian == Endian::Little
            })
            .expect("the counter offset was not reported");
        assert!(counter.monotonic);
        assert!(counter.meanings.contains(&Meaning::SecondsCounter));
    }

    #[test]
    fn the_opcode_and_the_padding_come_back_as_constants() {
        let analysis = analyse(&group_of(30));
        assert!(analysis.constants.contains(&(0, 0x03)));
        assert!(analysis.constants.contains(&(14, 0x7E)));
    }

    #[test]
    fn a_frame_of_constants_claims_no_voltages() {
        // What a capture taken with nothing plugged in looks like.
        let group = Group {
            characteristic: "FFF1".to_string(),
            len: 6,
            opcode: Some(0x03),
            frames: vec![vec![0x03, 0x68, 0x10, 0x68, 0x10, 0x00]; 20],
        };
        let analysis = analyse(&group);
        assert!(analysis.fields.is_empty());
        assert_eq!(analysis.constants.len(), 6);
    }

    #[test]
    fn frames_are_grouped_by_shape_with_the_commonest_first() {
        let frames = vec![
            ("FFF1".to_string(), vec![0x03, 0x01]),
            ("FFF1".to_string(), vec![0x03, 0x02]),
            ("FFF1".to_string(), vec![0x05, 0x01, 0x02]),
            ("FFF4".to_string(), vec![0x03, 0x09]),
        ];
        let groups = group(&frames, Some(0));
        assert_eq!(groups[0].frames.len(), 2);
        assert_eq!(groups[0].opcode, Some(0x03));
        assert_eq!(groups.len(), 3);
    }
}
