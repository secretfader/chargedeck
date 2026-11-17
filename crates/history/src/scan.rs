//! Attaching a scanned serial to a run.
//!
//! The charger reports nothing that separates two packs of the same shape,
//! so every identity in [`crate::pack`] is worked out by elimination. That
//! guess has been wrong in practice: it has invented packs that do not
//! exist and merged ones that do. A serial read off a label on the battery
//! answers the question outright.
//!
//! What it cannot answer is which socket the battery went into, because a
//! phone camera has no idea. This module is the rule for working that out,
//! and it is deliberately three rules rather than one, because the three
//! obvious ways of doing it each fail in a case the others handle.
//!
//! - A run has just started on exactly one channel and nothing is bound to
//!   it. That is the pack, with no further asking. This is the common case:
//!   put the battery on, scan it, done.
//! - Runs have just started on both channels. Nothing here can tell which
//!   is which, so say so and let whoever is holding the phone decide. The
//!   alternative is a coin toss recorded as a fact.
//! - Nothing is running. The scan is held and attaches to the next run to
//!   start, which is what happens when the labels are scanned at the shelf
//!   on the way to the bench.

use serde::{Deserialize, Serialize};

/// How long after a run starts a scan may still be taken to mean it.
///
/// Three minutes, which is far longer than it takes to seat a pack and
/// reach for a phone, and far shorter than any charge.
pub const BIND_WINDOW_S: i64 = 180;

/// How long a scan with nowhere to go waits for a run to start.
///
/// Ten minutes covers walking a shelf of packs to the bench. Beyond that a
/// forgotten scan should expire rather than attach itself to something
/// unrelated hours later.
pub const ARMED_FOR_S: i64 = 600;

/// A scan waiting for a run to attach itself to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Armed {
    /// The serial read off the label.
    pub serial: String,
    /// The channel it was meant for, where the scanner said.
    pub channel: Option<u8>,
    /// When it was scanned.
    pub at: i64,
}

impl Armed {
    /// Whether this scan is still waiting rather than stale.
    pub fn is_live(&self, now: i64) -> bool {
        now.saturating_sub(self.at) <= ARMED_FOR_S
    }

    /// Whether it should attach to a run on this channel.
    pub fn wants(&self, channel: u8) -> bool {
        self.channel.is_none_or(|wanted| wanted == channel)
    }
}

/// What a scan did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scanned {
    /// It attached to a run that is already going.
    Attached {
        /// The pack it named.
        pack: String,
        /// Which channel that run is on.
        channel: u8,
        /// Which run.
        session: String,
        /// Whether this serial had not been seen before.
        fresh: bool,
    },
    /// Nothing was running, so it is waiting for the next run to start.
    Waiting {
        /// The pack it named.
        pack: String,
        /// The channel it will wait for, or any.
        channel: Option<u8>,
        /// Whether this serial had not been seen before.
        fresh: bool,
    },
    /// Both channels started together and nothing can say which is which.
    Ambiguous {
        /// The channels it could mean.
        channels: Vec<u8>,
    },
}

/// Which open runs a scan could reasonably mean.
///
/// A run qualifies if it started recently enough, and if nothing has
/// already claimed it. A run whose pack is already settled by an earlier
/// scan is not up for grabs, or scanning the second pack of a pair would
/// take the first one's identity away from it.
pub fn candidates(open: &[(u8, i64, bool)], now: i64) -> Vec<u8> {
    let mut found: Vec<u8> = open
        .iter()
        .filter(|(_, started, claimed)| !claimed && now.saturating_sub(*started) <= BIND_WINDOW_S)
        .map(|(channel, _, _)| *channel)
        .collect();
    found.sort_unstable();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_that_has_just_started_is_the_obvious_candidate() {
        assert_eq!(candidates(&[(1, 1_000, false)], 1_060), vec![1]);
    }

    #[test]
    fn a_run_from_an_hour_ago_is_not_what_was_just_scanned() {
        // Otherwise scanning a pack on the shelf would rename whatever has
        // been charging all afternoon.
        assert!(candidates(&[(1, 1_000, false)], 1_000 + 3_600).is_empty());
    }

    #[test]
    fn a_run_already_claimed_by_a_scan_is_left_alone() {
        // Scanning the second of a pair must not take the first one's
        // identity away from it.
        assert_eq!(
            candidates(&[(1, 1_000, true), (2, 1_010, false)], 1_060),
            vec![2]
        );
    }

    #[test]
    fn both_channels_starting_together_leaves_two_candidates() {
        assert_eq!(
            candidates(&[(1, 1_000, false), (2, 1_004, false)], 1_060),
            vec![1, 2]
        );
    }

    #[test]
    fn a_scan_waits_a_while_and_then_gives_up() {
        let armed = Armed {
            serial: "PK-0007".to_string(),
            channel: None,
            at: 1_000,
        };
        assert!(armed.is_live(1_000 + ARMED_FOR_S));
        assert!(!armed.is_live(1_000 + ARMED_FOR_S + 1));
    }

    #[test]
    fn a_scan_meant_for_one_channel_does_not_take_the_other() {
        let anywhere = Armed {
            serial: "PK-0007".to_string(),
            channel: None,
            at: 1_000,
        };
        assert!(anywhere.wants(1) && anywhere.wants(2));

        let picky = Armed {
            channel: Some(2),
            ..anywhere
        };
        assert!(!picky.wants(1));
        assert!(picky.wants(2));
    }
}
