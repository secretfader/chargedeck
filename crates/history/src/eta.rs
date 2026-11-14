//! How much longer the run in progress has.
//!
//! # Why the obvious arithmetic is wrong
//!
//! Remaining capacity divided by current looks like the answer and is not.
//! A lithium charge has two halves: constant current, where the charger holds
//! the set amps and the pack climbs steadily, and constant voltage, where the
//! pack has reached its ceiling and the current tapers away while the last
//! few per cent trickle in. The taper can take as long as a quarter of the
//! charge, and every estimate that assumes the current holds promises a
//! finish it cannot deliver. Worse, it promises it most confidently right at
//! the end, where somebody is standing over the bench waiting.
//!
//! # What this does instead
//!
//! It remembers. The same pack at the same rate takes about the same time,
//! and a finished session keeps a curve of state of charge against the
//! charger's clock. So the estimate is: find where this run has got to, look
//! up how long past runs of this pack still had to go from that same point,
//! and take the middle answer. The taper is included because it happened.
//!
//! Past runs at a different current still help. A charge at 4 A climbs at
//! roughly twice the rate of one at 2 A, so the old curve is scaled by how
//! this run's pace compares with that one's at the same point. That is one
//! ratio rather than a model of the chemistry, and it is enough.
//!
//! Where there is no history, two weaker methods stand in, and both say so.
//! An estimate from this run's own climb rate ignores the taper and finishes
//! early. An estimate from capacity and current does the same. They are
//! offered with the basis attached so that nothing downstream presents a
//! guess in the same voice as a measurement.

use serde::{Deserialize, Serialize};

use crate::reading::{Kind, Reading};
use crate::session::Session;

/// How much of the run must be behind it before its own climb rate is trusted.
const RATE_SPAN: u8 = 8;

/// The widest a pace correction may stretch a remembered curve.
///
/// Beyond this the two runs are not comparable and the scaling is doing more
/// harm than the raw figure would. A run four times faster than the one being
/// compared against is not the same job.
const PACE_LIMIT: f64 = 4.0;

/// The allowance made for the constant voltage tail when guessing blind.
///
/// Only used by the two methods that have no history to learn it from. A
/// rough fifteen per cent, which is the right order for a lithium pack and
/// much closer than the nothing these methods would otherwise allow.
const TAIL_ALLOWANCE: f64 = 1.15;

/// Where an estimate came from.
///
/// Carried rather than discarded so a display can be honest. "About twelve
/// minutes, from nine past charges" and "about twelve minutes, from the
/// current climb rate" deserve different amounts of trust, and only the
/// estimator knows which it produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Basis {
    /// Measured against past runs of this pack.
    History {
        /// How many past runs the estimate drew on.
        charges: u32,
    },
    /// Extrapolated from how fast this run is climbing.
    Rate,
    /// Worked out from what is left to put in and how fast it is going in.
    Capacity,
}

impl Basis {
    /// Whether this estimate rests on runs that actually happened.
    pub fn is_measured(self) -> bool {
        matches!(self, Basis::History { .. })
    }

    /// A short phrase for a display, as in `from 9 past charges`.
    pub fn why(self) -> String {
        match self {
            Basis::History { charges: 1 } => "from 1 past charge".to_string(),
            Basis::History { charges } => format!("from {charges} past charges"),
            Basis::Rate => "from the climb rate".to_string(),
            Basis::Capacity => "from capacity and current".to_string(),
        }
    }
}

/// How long the run in progress has left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Eta {
    /// Seconds remaining.
    pub seconds: u32,
    /// Where the number came from.
    pub basis: Basis,
}

impl Eta {
    /// The estimate as a person would say it, as in `1 h 05 min`.
    ///
    /// Rounded to the minute above a minute, because a charger estimate
    /// accurate to the second would be claiming a precision none of this has.
    pub fn human(&self) -> String {
        let minutes = self.seconds.div_ceil(60);
        match minutes {
            0 => "done".to_string(),
            1..=59 => format!("{minutes} min"),
            _ => format!("{} h {:02} min", minutes / 60, minutes % 60),
        }
    }
}

/// Estimate how much longer a run has.
///
/// `past` is every finished session for the same pack, in any order.
/// `capacity_mah` is what the pack is believed to hold, where that is known.
/// Returns nothing where nothing useful can be said, which is better than a
/// number nobody should act on.
pub fn estimate(
    open: &Session,
    live: &Reading,
    past: &[Session],
    capacity_mah: Option<u32>,
) -> Option<Eta> {
    let soc = live.soc_percent.or(open.end_soc)?;

    if let Some(eta) = from_history(open, live, past, soc) {
        return Some(eta);
    }
    if open.kind != Kind::Charge {
        return None;
    }
    if soc >= 100 {
        // Past the top with nothing remembered about the tail. Saying "done"
        // would be a lie the charger itself has not told yet.
        return None;
    }
    from_rate(open, soc).or_else(|| from_capacity(live, soc, capacity_mah))
}

/// The good estimate: what past runs of this pack did from here.
fn from_history(open: &Session, live: &Reading, past: &[Session], soc: u8) -> Option<Eta> {
    let usable: Vec<&Session> = past
        .iter()
        .filter(|session| {
            session.id != open.id
                && session.kind == open.kind
                && session.finished()
                && !session.resumed
                && session.elapsed_at(soc).is_some()
                && session
                    .curve
                    .first()
                    .is_some_and(|(first, _)| *first <= soc)
        })
        .collect();
    if usable.is_empty() {
        return None;
    }

    // Prefer runs at the same current. Same pack, same rate, same answer, and
    // no pace correction needed.
    let same_rate: Vec<&&Session> = usable
        .iter()
        .filter(|session| matching_rate(session.target_ma, open.target_ma))
        .collect();
    let chosen: Vec<&Session> = if same_rate.is_empty() {
        usable.clone()
    } else {
        same_rate.into_iter().copied().collect()
    };

    let here = live.elapsed_s.or(open.duration_s).unwrap_or(0);
    let mut estimates: Vec<u32> = chosen
        .iter()
        .filter_map(|session| {
            let remaining = session.remaining_from(soc)?;
            Some((remaining as f64 * pace(session, soc, here)).round() as u32)
        })
        .collect();
    if estimates.is_empty() {
        return None;
    }
    estimates.sort_unstable();

    Some(Eta {
        seconds: crate::metrics::median(&estimates)?,
        basis: Basis::History {
            charges: u32::try_from(estimates.len()).unwrap_or(u32::MAX),
        },
    })
}

/// How this run's pace compares with a remembered one, at the same point.
///
/// One over the ratio of the clocks. A run that reached this percentage in
/// half the time the old one did is going twice as fast, so the old run's
/// remaining time is halved. Clamped, and abandoned entirely where the old
/// run was too young at this point for the comparison to mean anything.
fn pace(session: &Session, soc: u8, here: u32) -> f64 {
    let there = match session.elapsed_at(soc) {
        Some(elapsed) if elapsed > 120 => elapsed,
        _ => return 1.0,
    };
    if here == 0 {
        return 1.0;
    }
    (f64::from(here) / f64::from(there)).clamp(1.0 / PACE_LIMIT, PACE_LIMIT)
}

/// Whether two programmed currents are near enough to call the same.
fn matching_rate(left: Option<u32>, right: Option<u32>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) if left > 0 && right > 0 => {
            let (low, high) = (left.min(right), left.max(right));
            u64::from(high) * 10 <= u64::from(low) * 11
        }
        _ => false,
    }
}

/// The fallback: extrapolate this run's own climb.
///
/// Honest about being a floor. The climb measured so far is the constant
/// current climb, and the charge will not keep it up to the end.
fn from_rate(open: &Session, soc: u8) -> Option<Eta> {
    let start = open.curve.first()?.0;
    if soc.saturating_sub(start) < RATE_SPAN {
        return None;
    }
    let here = open.elapsed_at(soc)?;
    let there = open.elapsed_at(start)?;
    let climbed = soc - start;
    let spent = here.checked_sub(there)?;
    if spent == 0 || climbed == 0 {
        return None;
    }

    let per_point = f64::from(spent) / f64::from(climbed);
    let left = f64::from(100 - soc) * per_point * TAIL_ALLOWANCE;
    Some(Eta {
        seconds: left.round().max(0.0) as u32,
        basis: Basis::Rate,
    })
}

/// The last resort: what is left to put in, over how fast it is going in.
fn from_capacity(live: &Reading, soc: u8, capacity_mah: Option<u32>) -> Option<Eta> {
    let capacity = capacity_mah.filter(|mah| *mah > 0)?;
    let current = live.current_ma.filter(|ma| *ma > 0)?;
    let remaining = f64::from(capacity) * f64::from(100 - soc) / 100.0;
    let hours = remaining / f64::from(current);
    Some(Eta {
        seconds: (hours * 3_600.0 * TAIL_ALLOWANCE).round().max(0.0) as u32,
        basis: Basis::Capacity,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures;

    /// Three past charges of the same pack, each about forty minutes.
    fn history() -> Vec<Session> {
        vec![
            fixtures::charge("c1-1", 1_000, 20, 1_000, 2_400),
            fixtures::charge("c1-2", 90_000, 25, 960, 2_280),
            fixtures::charge("c1-3", 180_000, 18, 1_030, 2_520),
        ]
    }

    #[test]
    fn with_history_the_estimate_comes_from_what_past_runs_actually_did() {
        // Halfway up, with three past charges to go on.
        let open = fixtures::open(20, 60, 1_000);
        let eta = estimate(&open, &fixtures::live(60, 1_000), &history(), Some(1_250)).unwrap();

        assert_eq!(eta.basis, Basis::History { charges: 3 });
        assert!(eta.basis.is_measured());
        // Past runs took roughly 2400 seconds from twenty per cent and reach
        // sixty about a third of the way in, so something over half an hour
        // is left.
        assert!(
            (1_000..2_200).contains(&eta.seconds),
            "{} seconds is not plausible",
            eta.seconds
        );
    }

    #[test]
    fn the_taper_is_included_because_it_happened() {
        // At ninety five per cent a naive estimate says almost nothing is
        // left. The remembered curve knows the last stretch is the slow one.
        let open = fixtures::open(20, 95, 2_000);
        let eta = estimate(&open, &fixtures::live(95, 2_000), &history(), Some(1_250)).unwrap();
        assert!(
            eta.seconds > 240,
            "{} seconds ignores the constant voltage tail",
            eta.seconds
        );
    }

    #[test]
    fn a_faster_charge_than_the_one_remembered_is_scaled_down() {
        // Same pack, same point, but this run got there in half the time, so
        // it should be told it has about half as long to go.
        let steady = fixtures::open(20, 60, 1_000);
        let quick = fixtures::open(20, 60, 500);

        let slow_eta = estimate(&steady, &fixtures::live(60, 1_000), &history(), None).unwrap();
        let fast_eta = estimate(&quick, &fixtures::live(60, 500), &history(), None).unwrap();

        assert!(
            fast_eta.seconds < slow_eta.seconds,
            "{} should be under {}",
            fast_eta.seconds,
            slow_eta.seconds
        );
        let ratio = f64::from(fast_eta.seconds) / f64::from(slow_eta.seconds);
        assert!((0.4..0.7).contains(&ratio), "scaled by {ratio}");
    }

    #[test]
    fn past_runs_at_the_same_current_are_preferred() {
        let mut mixed = history();
        for session in mixed.iter_mut() {
            session.target_ma = Some(4_000);
        }
        // One slow charge at the rate this run is actually using.
        let mut slow = fixtures::charge("c1-slow", 300_000, 20, 1_000, 4_800);
        slow.target_ma = Some(2_000);
        mixed.push(slow);

        let open = fixtures::open(20, 60, 1_000);
        let eta = estimate(&open, &fixtures::live(60, 1_000), &mixed, None).unwrap();
        assert_eq!(
            eta.basis,
            Basis::History { charges: 1 },
            "the three at the wrong rate should have been set aside"
        );
    }

    #[test]
    fn a_charge_that_started_above_this_run_cannot_speak_for_it() {
        // Every past charge began at eighty per cent, so none of them knows
        // anything about the climb from thirty.
        let past: Vec<Session> = (0..3)
            .map(|n| fixtures::charge(&format!("c1-{n}"), 1_000 + n * 9_000, 80, 250, 900))
            .collect();
        let open = fixtures::open(30, 35, 300);
        let eta = estimate(&open, &fixtures::live(35, 300), &past, Some(1_250)).unwrap();
        assert!(
            !eta.basis.is_measured(),
            "{:?} is not honest here",
            eta.basis
        );
    }

    #[test]
    fn without_history_the_climb_rate_stands_in_and_says_so() {
        let open = fixtures::open(20, 60, 1_000);
        let eta = estimate(&open, &fixtures::live(60, 1_000), &[], None).unwrap();
        assert_eq!(eta.basis, Basis::Rate);
        assert_eq!(eta.basis.why(), "from the climb rate");
        assert!(eta.seconds > 0);
    }

    #[test]
    fn a_run_too_young_to_have_a_rate_falls_back_to_capacity() {
        // Three per cent in is not a climb rate. With a known capacity there
        // is still something to say.
        let open = fixtures::open(20, 23, 90);
        let eta = estimate(&open, &fixtures::live(23, 90), &[], Some(1_250)).unwrap();
        assert_eq!(eta.basis, Basis::Capacity);
        // 77 per cent of 1250 mAh at 2 A is about half an hour, plus the tail.
        assert!(
            (1_800..2_400).contains(&eta.seconds),
            "{} seconds is not plausible",
            eta.seconds
        );
    }

    #[test]
    fn with_neither_history_nor_capacity_nothing_is_claimed() {
        let open = fixtures::open(20, 22, 60);
        let mut live = fixtures::live(22, 60);
        live.current_ma = None;
        assert_eq!(estimate(&open, &live, &[], None), None);
    }

    #[test]
    fn a_full_pack_with_nothing_remembered_declines_to_call_it_done() {
        // The charger has not said it finished, so neither does this.
        let open = fixtures::open(20, 100, 2_300);
        assert_eq!(
            estimate(&open, &fixtures::live(100, 2_300), &[], Some(1_250)),
            None
        );
    }

    #[test]
    fn an_interrupted_past_run_is_not_evidence() {
        let mut past = history();
        for session in past.iter_mut() {
            session.complete = false;
        }
        let open = fixtures::open(20, 60, 1_000);
        let eta = estimate(&open, &fixtures::live(60, 1_000), &past, None).unwrap();
        assert_eq!(eta.basis, Basis::Rate);
    }

    #[test]
    fn a_resumed_past_run_is_not_evidence_either() {
        // Its curve is missing the beginning, so its timings are short.
        let mut past = history();
        for session in past.iter_mut() {
            session.resumed = true;
        }
        let open = fixtures::open(20, 60, 1_000);
        assert_eq!(
            estimate(&open, &fixtures::live(60, 1_000), &past, None)
                .unwrap()
                .basis,
            Basis::Rate
        );
    }

    #[test]
    fn the_run_in_progress_is_not_counted_as_its_own_evidence() {
        let open = fixtures::open(20, 60, 1_000);
        let mut past = history();
        past.push({
            let mut copy = open.clone();
            copy.complete = true;
            copy.ended = Some(copy.started + 2_000);
            copy
        });
        let eta = estimate(&open, &fixtures::live(60, 1_000), &past, None).unwrap();
        assert_eq!(eta.basis, Basis::History { charges: 3 });
    }

    #[test]
    fn estimates_read_the_way_a_person_says_them() {
        assert_eq!(
            Eta {
                seconds: 0,
                basis: Basis::Rate
            }
            .human(),
            "done"
        );
        assert_eq!(
            Eta {
                seconds: 90,
                basis: Basis::Rate
            }
            .human(),
            "2 min"
        );
        assert_eq!(
            Eta {
                seconds: 3_900,
                basis: Basis::Rate
            }
            .human(),
            "1 h 05 min"
        );
        assert_eq!(Basis::History { charges: 1 }.why(), "from 1 past charge");
        assert_eq!(Basis::History { charges: 9 }.why(), "from 9 past charges");
    }
}
