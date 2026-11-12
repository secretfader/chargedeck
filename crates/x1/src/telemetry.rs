//! What the charger is doing, in units a human reads.
//!
//! This is the shape everything above the decoder works with, and it is fixed
//! independently of the wire format. The Ovonic's bytes are not documented, so
//! the field map will change as captures reveal it; deciding the output shape
//! first means that churn stops at the decoder instead of reaching the display
//! and the log.
//!
//! Every field is an [`Option`]. A charger reports what it has, and an empty
//! field means nothing was found rather than zero, which matters because zero
//! volts and no reading are very different pieces of news on a charger.

/// How many cells the X1 Ultra supports per channel.
///
/// Six, from the specification: 1S to 6S LiPo and LiHV. The balance leads
/// expose each cell, so a frame carrying per cell voltages has room for six.
pub const MAX_CELLS: usize = 6;

/// How many independent channels the charger has.
///
/// Two. It is a dual charger, and the two halves run their own programs, so a
/// snapshot holds two of everything rather than one.
pub const CHANNELS: usize = 2;

/// What a channel is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Activity {
    /// Nothing is happening, or nothing says otherwise.
    #[default]
    Unknown,
    /// Sitting with no program running.
    Idle,
    /// Putting energy in.
    Charging,
    /// Taking energy out.
    Discharging,
    /// Moving energy between cells.
    Balancing,
    /// Charging to the storage voltage.
    Storage,
    /// The program finished.
    Done,
    /// The charger stopped on an error.
    Fault,
    /// Something the decoder has seen but not yet identified.
    ///
    /// Kept rather than folded into [`Activity::Unknown`] so an unrecognised
    /// state code appears in the log as a number worth chasing instead of
    /// disappearing.
    Code(u8),
}

impl std::fmt::Display for Activity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Activity::Unknown => write!(f, "unknown"),
            Activity::Idle => write!(f, "idle"),
            Activity::Charging => write!(f, "charging"),
            Activity::Discharging => write!(f, "discharging"),
            Activity::Balancing => write!(f, "balancing"),
            Activity::Storage => write!(f, "storage"),
            Activity::Done => write!(f, "done"),
            Activity::Fault => write!(f, "fault"),
            Activity::Code(code) => write!(f, "state {code:#04X}"),
        }
    }
}

/// What chemistry a channel is set to.
///
/// The list the charger supports, from the product page and the app's own
/// Battery Type row. The target voltage per cell follows from this, which is
/// why it is worth decoding: 4.35 V on LiHV against 4.20 V on LiPo is the
/// difference between a full pack and a damaged one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Chemistry {
    /// Nothing says which.
    #[default]
    Unknown,
    /// Ordinary lithium polymer, 4.20 V a cell.
    LiPo,
    /// High voltage lithium polymer, 4.35 V a cell.
    LiHV,
    /// Lithium ion.
    LiIon,
    /// Lithium iron phosphate.
    LiFe,
    /// Nickel metal hydride.
    NiMh,
    /// Nickel cadmium.
    NiCd,
    /// Lead acid.
    Pb,
    /// A code the decoder has seen but cannot name yet.
    Code(u8),
}

impl std::fmt::Display for Chemistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Chemistry::Unknown => write!(f, "unknown"),
            Chemistry::LiPo => write!(f, "LiPo"),
            Chemistry::LiHV => write!(f, "LiHV"),
            Chemistry::LiIon => write!(f, "LiIon"),
            Chemistry::LiFe => write!(f, "LiFe"),
            Chemistry::NiMh => write!(f, "NiMH"),
            Chemistry::NiCd => write!(f, "NiCd"),
            Chemistry::Pb => write!(f, "Pb"),
            Chemistry::Code(code) => write!(f, "chemistry {code:#04X}"),
        }
    }
}

/// One channel's state at a moment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Channel {
    /// Which channel this is, counting from one as the front panel does.
    pub index: u8,
    /// What it is doing.
    pub activity: Activity,
    /// Pack voltage in millivolts.
    pub pack_mv: Option<u32>,
    /// Current in milliamps, positive into the pack.
    pub current_ma: Option<i32>,
    /// Per cell voltages in millivolts, as many as the pack has.
    pub cells_mv: Vec<u32>,
    /// Charge put in or taken out this run, in milliamp hours.
    pub charge_mah: Option<u32>,
    /// Internal resistance per cell in milliohms, which the app displays.
    pub resistance_mohm: Vec<u32>,
    /// How long the program has been running, in seconds.
    pub elapsed_s: Option<u32>,
    /// Pack temperature in tenths of a degree Celsius.
    pub temp_dc: Option<i16>,
    /// State of charge as a percentage, which the app shows in the dial.
    pub soc_percent: Option<u8>,
    /// What chemistry the channel is set to.
    pub chemistry: Chemistry,
    /// How many cells the channel is configured for.
    ///
    /// Not the same as the number of cells reported, and the difference is
    /// worth seeing: a 6S pack on a channel set to 4S is a mistake you want
    /// to catch before the program starts, not after.
    pub set_cells: Option<u8>,
    /// Target voltage per the program, in millivolts.
    pub target_mv: Option<u32>,
    /// Target current per the program, in milliamps.
    pub target_ma: Option<u32>,
    /// Power the charger reports for this channel, in whole watts.
    ///
    /// Preferred over multiplying voltage by current, because it is what the
    /// charger itself says and it accounts for whatever the charger accounts
    /// for. [`Channel::power_mw`] remains for the case where this is absent.
    pub power_w: Option<i32>,
}

impl Channel {
    /// The letter on the front panel, for the channels that have one.
    ///
    /// Confirmed on 2026-11-12: a pack in the left socket reports passageway
    /// 0, which this stores as index 1. A method rather than a comment, so a
    /// reader is not left remembering that the wire counts from zero while
    /// the panel counts from A.
    pub fn label(&self) -> String {
        match self.index {
            1 => "A".to_string(),
            2 => "B".to_string(),
            other => other.to_string(),
        }
    }

    /// The spread between the highest and lowest cell, in millivolts.
    ///
    /// The number that actually tells you whether a pack is in trouble, and
    /// the one the charger's own screen is too small to show well.
    pub fn cell_spread_mv(&self) -> Option<u32> {
        let high = self.cells_mv.iter().copied().max()?;
        let low = self.cells_mv.iter().copied().min()?;
        Some(high - low)
    }

    /// Cell count, from the cells actually reported.
    pub fn cells(&self) -> usize {
        self.cells_mv.len()
    }

    /// Power in milliwatts, where both halves are known.
    pub fn power_mw(&self) -> Option<i64> {
        let pack = i64::from(self.pack_mv?);
        let current = i64::from(self.current_ma?);
        Some(pack * current / 1000)
    }

    /// Whether the pack on the channel has more cells than the program expects.
    ///
    /// Returns nothing unless both numbers are known, because a disagreement
    /// is only meaningful when both sides have spoken.
    pub fn cell_count_mismatch(&self) -> Option<(u8, u8)> {
        let set = self.set_cells?;
        let measured = u8::try_from(self.cells()).ok()?;
        (measured > 0 && set > 0 && measured != set).then_some((set, measured))
    }

    /// Whether anything at all is known about this channel.
    ///
    /// An empty channel is the ordinary case on a dual charger with one pack
    /// on it, and the display skips those rather than printing a row of
    /// dashes.
    pub fn is_empty(&self) -> bool {
        self.activity == Activity::Unknown
            && self.pack_mv.is_none()
            && self.current_ma.is_none()
            && self.cells_mv.is_empty()
            && self.charge_mah.is_none()
            && self.elapsed_s.is_none()
            && self.temp_dc.is_none()
            && self.soc_percent.is_none()
            && self.chemistry == Chemistry::Unknown
            && self.set_cells.is_none()
            && self.target_mv.is_none()
            && self.target_ma.is_none()
            && self.power_w.is_none()
    }
}

/// The whole charger at a moment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// Both channels.
    pub channels: [Channel; CHANNELS],
    /// Input voltage in millivolts, which on DC is the supply battery.
    pub input_mv: Option<u32>,
    /// Internal temperature in tenths of a degree Celsius.
    pub internal_dc: Option<i16>,
    /// Firmware version as the charger reports it.
    pub firmware: Option<String>,
    /// Fields seen in the frame that nothing is known about yet.
    ///
    /// Carried through rather than dropped, so a long run logs the bytes that
    /// are still a mystery alongside the ones that are not. This is how the
    /// field map gets filled in without a second bench session.
    pub unexplained: Vec<(String, u32)>,
}

impl Snapshot {
    /// A snapshot with the channels numbered the way the panel numbers them.
    pub fn new() -> Self {
        let mut snapshot = Snapshot::default();
        for (index, channel) in snapshot.channels.iter_mut().enumerate() {
            channel.index = index as u8 + 1;
        }
        snapshot
    }

    /// Whether anything is known at all.
    pub fn is_empty(&self) -> bool {
        self.channels.iter().all(Channel::is_empty)
            && self.input_mv.is_none()
            && self.internal_dc.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_spread_is_the_number_worth_watching() {
        let channel = Channel {
            cells_mv: vec![4150, 4152, 3980, 4149],
            ..Channel::default()
        };
        assert_eq!(channel.cell_spread_mv(), Some(172));
        assert_eq!(channel.cells(), 4);
        assert_eq!(Channel::default().cell_spread_mv(), None);
    }

    #[test]
    fn power_needs_both_halves_and_keeps_the_sign() {
        let charging = Channel {
            pack_mv: Some(16_800),
            current_ma: Some(16_000),
            ..Channel::default()
        };
        assert_eq!(charging.power_mw(), Some(268_800));
        let discharging = Channel {
            pack_mv: Some(16_800),
            current_ma: Some(-2_000),
            ..Channel::default()
        };
        assert_eq!(discharging.power_mw(), Some(-33_600));
        assert_eq!(
            Channel {
                pack_mv: Some(16_800),
                ..Channel::default()
            }
            .power_mw(),
            None
        );
    }

    #[test]
    fn an_unidentified_state_code_survives_as_a_number() {
        assert_eq!(Activity::Code(0x7F).to_string(), "state 0x7F");
    }

    #[test]
    fn channels_are_named_the_way_the_front_panel_names_them() {
        // Passageway 0 is stored as index 1, and that socket is the left one.
        assert_eq!(
            Channel {
                index: 1,
                ..Channel::default()
            }
            .label(),
            "A"
        );
        assert_eq!(
            Channel {
                index: 2,
                ..Channel::default()
            }
            .label(),
            "B"
        );
    }

    #[test]
    fn a_pack_bigger_than_the_program_expects_is_flagged() {
        let channel = Channel {
            set_cells: Some(4),
            cells_mv: vec![3_800; 6],
            ..Channel::default()
        };
        assert_eq!(channel.cell_count_mismatch(), Some((4, 6)));

        let agreed = Channel {
            set_cells: Some(6),
            cells_mv: vec![3_800; 6],
            ..Channel::default()
        };
        assert_eq!(agreed.cell_count_mismatch(), None);

        // One side silent is not a disagreement.
        assert_eq!(
            Channel {
                set_cells: Some(4),
                ..Channel::default()
            }
            .cell_count_mismatch(),
            None
        );
    }

    #[test]
    fn a_channel_holding_only_a_chemistry_is_not_empty() {
        let channel = Channel {
            chemistry: Chemistry::LiHV,
            ..Channel::default()
        };
        assert!(!channel.is_empty());
        assert_eq!(channel.chemistry.to_string(), "LiHV");
    }

    #[test]
    fn a_new_snapshot_numbers_channels_from_one() {
        let snapshot = Snapshot::new();
        assert_eq!(snapshot.channels[0].index, 1);
        assert_eq!(snapshot.channels[1].index, 2);
        assert!(snapshot.is_empty());
    }
}
