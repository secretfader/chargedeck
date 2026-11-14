//! One observation of one channel, as the recorder wants it.
//!
//! Deliberately not the decoder's [`Channel`]. This crate holds no opinion
//! about Bluetooth, about the Ovonic's byte layout, or about which crate owns
//! the radio; it takes plain numbers with a wall clock time attached and works
//! out what they mean over hours and months. Keeping the input a local type is
//! what lets the whole crate be tested from a table of made up numbers, and it
//! means a change to the wire format stops at the translation in the caller.
//!
//! [`Channel`]: ../../chargedeck_x1/telemetry/struct.Channel.html

use serde::{Deserialize, Serialize};

/// What a channel is doing, reduced to what the recorder needs to decide.
///
/// The decoder's activity list carries an unrecognised state as a number so
/// it survives into the log. Here that distinction has no use: an unknown
/// code cannot be scored as a charge, so it folds into [`RunState::Unknown`]
/// and the session ends like any other interruption.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RunState {
    /// Nothing is known about the channel.
    #[default]
    Unknown,
    /// Nothing is running.
    Idle,
    /// Putting energy in.
    Charging,
    /// Taking energy out.
    Discharging,
    /// Moving energy between cells.
    Balancing,
    /// Charging to the storage voltage.
    Storage,
    /// The program finished of its own accord.
    Done,
    /// The charger stopped on an error.
    Fault,
    /// A status code the decoder has seen but cannot name.
    ///
    /// Kept apart from [`RunState::Unknown`], which means nothing is known at
    /// all. This means the charger said something definite that has not been
    /// identified yet, and the difference matters: treating it as "nothing is
    /// happening" ends whatever run was going on, which loses the run.
    Unrecognised(u8),
}

impl RunState {
    /// Whether a program is running.
    pub fn is_running(self) -> bool {
        matches!(
            self,
            RunState::Charging | RunState::Discharging | RunState::Balancing | RunState::Storage
        )
    }

    /// The kind of session this state belongs to, for a running state.
    pub fn kind(self) -> Option<Kind> {
        match self {
            RunState::Charging => Some(Kind::Charge),
            RunState::Discharging => Some(Kind::Discharge),
            RunState::Balancing => Some(Kind::Balance),
            RunState::Storage => Some(Kind::Storage),
            _ => None,
        }
    }
}

/// What a session was for.
///
/// Kept apart because the metrics mean different things per kind. Charge
/// sessions carry capacity and cycle count; a discharge says what came out,
/// which is a measurement of the pack rather than of the charge; a balance
/// run moves almost no charge at all and would drag every average down if it
/// were counted with the rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Energy in.
    #[default]
    Charge,
    /// Energy out.
    Discharge,
    /// Cell matching.
    Balance,
    /// Charging to a storage voltage rather than to full.
    Storage,
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Kind::Charge => write!(f, "charge"),
            Kind::Discharge => write!(f, "discharge"),
            Kind::Balance => write!(f, "balance"),
            Kind::Storage => write!(f, "storage"),
        }
    }
}

/// One channel, at one moment, with the time it was seen.
///
/// Every measurement is optional for the same reason it is in the decoder: a
/// charger with no pack on a channel genuinely reports nothing rather than
/// zero, and a metric that treated the two alike would record a run of
/// perfectly flat packs that were never there.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    /// When this was seen, in seconds since the epoch.
    pub at: i64,
    /// Which channel, counting from one as the front panel does.
    pub channel: u8,
    /// What the channel is doing.
    pub state: RunState,
    /// The chemistry the channel is set to, as the decoder spells it.
    pub chemistry: String,
    /// How many cells the program is set for.
    pub set_cells: Option<u8>,
    /// How many cells the balance leads actually report.
    pub cells: u8,
    /// Pack voltage in millivolts.
    pub pack_mv: Option<u32>,
    /// Current in milliamps, positive into the pack.
    pub current_ma: Option<i32>,
    /// Charge moved this run, in milliamp hours.
    pub charge_mah: Option<u32>,
    /// The charger's own clock for this run, in seconds.
    ///
    /// The single most useful field in this struct. It is what lets a session
    /// survive the agent being restarted, the link dropping, or the machine
    /// sleeping: the charger has been counting the whole time, so a run can be
    /// recognised and resumed rather than split into unrelated fragments.
    pub elapsed_s: Option<u32>,
    /// State of charge, as a percentage.
    pub soc_percent: Option<u8>,
    /// Pack temperature in tenths of a degree Celsius.
    pub temp_dc: Option<i16>,
    /// The gap between the highest and lowest cell, in millivolts.
    pub spread_mv: Option<u32>,
    /// Per cell internal resistance, in tenths of a milliohm.
    pub resistance_tenths_mohm: Vec<u32>,
    /// The current the program is set to, in milliamps.
    pub target_ma: Option<u32>,
    /// The voltage the program is aiming at, in millivolts.
    pub target_mv: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unrecognised_code_neither_runs_nor_opens_a_session() {
        // It must not start a run, because nobody knows what it means. What
        // it must also not do is end one, and that is handled by the
        // recorder rather than here.
        assert!(!RunState::Unrecognised(7).is_running());
        assert_eq!(RunState::Unrecognised(7).kind(), None);
    }

    #[test]
    fn only_the_running_states_count_as_running() {
        assert!(RunState::Charging.is_running());
        assert!(RunState::Storage.is_running());
        assert!(!RunState::Done.is_running());
        assert!(!RunState::Idle.is_running());
        assert!(!RunState::Fault.is_running());
    }

    #[test]
    fn a_running_state_names_the_kind_of_session_it_opens() {
        assert_eq!(RunState::Charging.kind(), Some(Kind::Charge));
        assert_eq!(RunState::Discharging.kind(), Some(Kind::Discharge));
        assert_eq!(RunState::Done.kind(), None);
    }
}
