//! Many finished runs reduced to the numbers an owner asks for.
//!
//! # Why a cycle count is not a count of charges
//!
//! Packs are rated in cycles, and a cycle means the pack's whole capacity
//! moved through it, not that somebody plugged it in. Twenty top ups from
//! eighty per cent are four cycles of wear, not twenty. Both numbers are
//! reported here because both get asked for, but the one that tracks wear is
//! [`PackHealth::equivalent_cycles`], and it is charge moved divided by what
//! the pack holds.
//!
//! # Why capacity is measured rather than assumed
//!
//! The charger counts the milliamp hours it puts in and reports state of
//! charge at both ends. Charge moved over the fraction of the pack it filled
//! is the pack's capacity, measured afresh every time it is charged. That
//! figure falling over months is the whole of battery health, and it comes
//! free from readings already being taken.
//!
//! The measurement is noisy: state of charge is reported to the nearest
//! percent, so a short top up divides a small number by a small number and
//! produces nonsense. [`Session::measured_capacity_mah`] refuses those, and
//! what is left is taken as a median rather than a mean, so one odd run
//! cannot drag the answer.

use serde::{Deserialize, Serialize};

use crate::pack::{Fingerprint, Pack, PackBook};
use crate::reading::Kind;
use crate::session::Session;

/// How many recent measurements stand for the pack as it is now.
const RECENT: usize = 5;

/// One finished charge, as a point on a chart.
///
/// Deliberately flat and small. This is what a health view plots, and it is
/// cheaper to compute once here than to make a drawing layer reason about
/// which sessions count and which units things are in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HealthPoint {
    /// Which session this came from.
    pub session: String,
    /// When the run started, in seconds since the epoch.
    pub at: i64,
    /// Whether the charger finished of its own accord.
    pub complete: bool,
    /// Charge moved, in milliamp hours.
    pub charge_mah: Option<u32>,
    /// What this run says the pack holds, in milliamp hours.
    pub capacity_mah: Option<u32>,
    /// How long it took, in seconds.
    pub duration_s: Option<u32>,
    /// State of charge at the start.
    pub start_soc: Option<u8>,
    /// State of charge at the end.
    pub end_soc: Option<u8>,
    /// The current the program was set to, in milliamps.
    pub target_ma: Option<u32>,
    /// Energy moved, in milliwatt hours.
    pub energy_mwh: Option<u64>,
    /// The cells' spread at the end, in millivolts.
    pub end_spread_mv: Option<u32>,
    /// Mean internal resistance across the cells, in milliohms.
    pub resistance_mohm: Option<f64>,
    /// The highest temperature seen, in tenths of a degree.
    pub peak_temp_dc: Option<i16>,
}

/// Everything known about one pack.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackHealth {
    /// The pack's identifier.
    pub pack: String,
    /// What the owner calls it.
    pub name: String,
    /// Chemistry and cell count.
    pub fingerprint: Fingerprint,
    /// The capacity on the label, if it was given.
    pub rated_mah: Option<u32>,
    /// Whether the pack has been taken out of service.
    pub retired: bool,
    /// Charges that ran to completion.
    pub charges: u32,
    /// Charges that were stopped early.
    pub interrupted: u32,
    /// Discharge runs.
    pub discharges: u32,
    /// Every milliamp hour ever put in.
    pub total_charge_mah: u64,
    /// Every milliwatt hour ever put in.
    pub total_energy_mwh: u64,
    /// Charge moved divided by what the pack holds.
    ///
    /// The number a pack is actually rated in. Absent until something is
    /// known about capacity, because without that this is a count of
    /// pluggings in rather than a measure of wear.
    pub equivalent_cycles: Option<f64>,
    /// Mean charge returned per completed charge, in milliamp hours.
    pub average_charge_mah: Option<u32>,
    /// Typical time for a completed charge, in seconds.
    pub median_charge_s: Option<u32>,
    /// What the pack holds now, in milliamp hours.
    pub capacity_mah: Option<u32>,
    /// What it held when the record began.
    pub capacity_first_mah: Option<u32>,
    /// Capacity now as a percentage of the yardstick.
    ///
    /// Against the rating on the label where one was given, and against the
    /// earliest measurement otherwise. The second is the weaker claim: it can
    /// only show decline since this program started watching, and a pack
    /// already worn when it arrived will read as healthy.
    pub health_percent: Option<u32>,
    /// Whether [`PackHealth::health_percent`] is measured against the label.
    pub health_against_rating: bool,
    /// Mean internal resistance across the cells now, in milliohms.
    pub resistance_mohm: Option<f64>,
    /// What it was when the record began.
    pub resistance_first_mohm: Option<f64>,
    /// The cells' spread at the end of the last charge, in millivolts.
    pub end_spread_mv: Option<u32>,
    /// When this pack was first charged, in seconds since the epoch.
    pub first_charge: Option<i64>,
    /// When it was last charged.
    pub last_charge: Option<i64>,
    /// One point per run, oldest first, for plotting.
    pub points: Vec<HealthPoint>,
}

/// Every pack, and the totals across all of them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Rollup {
    /// One entry per pack, most recently charged first.
    pub packs: Vec<PackHealth>,
    /// Every run on record, completed or not.
    pub sessions: u32,
    /// Every milliamp hour ever put into anything.
    pub total_charge_mah: u64,
    /// Every milliwatt hour ever put into anything.
    pub total_energy_mwh: u64,
}

impl Rollup {
    /// Reduce a pile of finished sessions to the numbers worth showing.
    ///
    /// Sessions still in progress are left out. A run that has not finished
    /// has no duration, no final capacity and no completion, so including it
    /// would move every average towards a charge that never happened.
    pub fn build(book: &PackBook, sessions: &[Session]) -> Self {
        let finished: Vec<&Session> = sessions
            .iter()
            .filter(|session| session.ended.is_some())
            .collect();

        let mut packs: Vec<PackHealth> = book
            .all()
            .iter()
            .map(|pack| {
                let mine: Vec<&Session> = finished
                    .iter()
                    .copied()
                    .filter(|session| session.pack.as_deref() == Some(pack.id.as_str()))
                    .collect();
                health(pack, &mine)
            })
            .filter(|health| health.charges + health.interrupted + health.discharges > 0)
            .collect();

        // Most recently used first, which is the order anybody wants to read
        // them in. A pack nobody has charged sorts last rather than first.
        packs.sort_by_key(|pack| std::cmp::Reverse(pack.last_charge));

        Rollup {
            sessions: u32::try_from(finished.len()).unwrap_or(u32::MAX),
            total_charge_mah: packs.iter().map(|pack| pack.total_charge_mah).sum(),
            total_energy_mwh: packs.iter().map(|pack| pack.total_energy_mwh).sum(),
            packs,
        }
    }

    /// One pack's figures by identifier.
    pub fn pack(&self, id: &str) -> Option<&PackHealth> {
        self.packs.iter().find(|pack| pack.pack == id)
    }
}

/// Reduce one pack's sessions.
fn health(pack: &Pack, sessions: &[&Session]) -> PackHealth {
    let charges: Vec<&&Session> = sessions
        .iter()
        .filter(|session| session.kind == Kind::Charge && session.finished())
        .collect();

    let points: Vec<HealthPoint> = {
        let mut points: Vec<HealthPoint> = sessions.iter().map(|session| point(session)).collect();
        points.sort_by_key(|point| point.at);
        points
    };

    // Capacity measurements in the order they were taken, so "now" and "when
    // this started" can be told apart.
    let capacities: Vec<u32> = points
        .iter()
        .filter_map(|point| point.capacity_mah)
        .collect();
    let capacity_mah = median(&tail(&capacities, RECENT));
    let capacity_first_mah = median(&head(&capacities, RECENT));

    let resistances: Vec<f64> = points
        .iter()
        .filter_map(|point| point.resistance_mohm)
        .collect();

    let total_charge_mah: u64 = charges
        .iter()
        .filter_map(|session| session.charge_mah)
        .map(u64::from)
        .sum();

    // The rating on the label is the better yardstick where it exists: it is
    // what the pack held when new, which is what wear is measured against.
    let yardstick = pack.rated_mah.or(capacity_first_mah);
    let against_rating = pack.rated_mah.is_some();

    let durations: Vec<u32> = charges
        .iter()
        .filter_map(|session| session.seconds())
        .collect();

    PackHealth {
        pack: pack.id.clone(),
        name: pack.name.clone(),
        fingerprint: pack.fingerprint.clone(),
        rated_mah: pack.rated_mah,
        retired: pack.retired,
        charges: u32::try_from(charges.len()).unwrap_or(u32::MAX),
        interrupted: count(sessions, |session| {
            session.kind == Kind::Charge && !session.finished()
        }),
        discharges: count(sessions, |session| session.kind == Kind::Discharge),
        total_charge_mah,
        total_energy_mwh: charges
            .iter()
            .filter_map(|session| session.energy_mwh)
            .sum(),
        equivalent_cycles: pack
            .rated_mah
            .or(capacity_mah)
            .filter(|capacity| *capacity > 0)
            .map(|capacity| total_charge_mah as f64 / f64::from(capacity)),
        average_charge_mah: (!charges.is_empty())
            .then(|| u32::try_from(total_charge_mah / charges.len() as u64).unwrap_or(u32::MAX))
            .filter(|mah| *mah > 0),
        median_charge_s: median(&durations),
        capacity_mah,
        capacity_first_mah,
        health_percent: match (capacity_mah, yardstick) {
            (Some(now), Some(then)) if then > 0 => {
                Some((u64::from(now) * 100 / u64::from(then)) as u32)
            }
            _ => None,
        },
        health_against_rating: against_rating,
        resistance_mohm: mean(&tail(&resistances, RECENT)),
        resistance_first_mohm: mean(&head(&resistances, RECENT)),
        end_spread_mv: points.last().and_then(|point| point.end_spread_mv),
        first_charge: points.first().map(|point| point.at),
        last_charge: points.last().map(|point| point.at),
        points,
    }
}

/// One session as a chart point.
fn point(session: &Session) -> HealthPoint {
    HealthPoint {
        session: session.id.clone(),
        at: session.started,
        complete: session.finished(),
        charge_mah: session.charge_mah,
        capacity_mah: session.measured_capacity_mah(),
        duration_s: session.seconds(),
        start_soc: session.start_soc,
        end_soc: session.end_soc,
        target_ma: session.target_ma,
        energy_mwh: session.energy_mwh,
        end_spread_mv: session.end_spread_mv,
        resistance_mohm: mean_resistance(&session.end_resistance_tenths_mohm),
        peak_temp_dc: session.peak_temp_dc,
    }
}

/// Mean resistance across the cells, in milliohms.
///
/// The wire carries tenths. A cell reading zero is one the charger did not
/// measure rather than a perfect cell, and averaging those in would make
/// every pack look better the fewer cells it managed to read.
pub fn mean_resistance(tenths: &[u32]) -> Option<f64> {
    let measured: Vec<u32> = tenths.iter().copied().filter(|value| *value > 0).collect();
    if measured.is_empty() {
        return None;
    }
    let total: u64 = measured.iter().map(|value| u64::from(*value)).sum();
    // To a tenth, which is the resolution the charger reports. Carrying the
    // full binary expansion into a JSON file only makes it harder to read and
    // claims a precision the measurement does not have.
    Some((total as f64 / measured.len() as f64).round() / 10.0)
}

/// How many sessions match.
fn count(sessions: &[&Session], matches: impl Fn(&Session) -> bool) -> u32 {
    u32::try_from(sessions.iter().filter(|session| matches(session)).count()).unwrap_or(u32::MAX)
}

/// The last few of a list.
fn tail<T: Copy>(values: &[T], many: usize) -> Vec<T> {
    values[values.len().saturating_sub(many)..].to_vec()
}

/// The first few of a list.
fn head<T: Copy>(values: &[T], many: usize) -> Vec<T> {
    values[..many.min(values.len())].to_vec()
}

/// The middle value, which is what to use when one odd run would spoil a mean.
pub fn median(values: &[u32]) -> Option<u32> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let middle = sorted.len() / 2;
    Some(if sorted.len() % 2 == 0 {
        (u64::from(sorted[middle - 1]) + u64::from(sorted[middle])).div_ceil(2) as u32
    } else {
        sorted[middle]
    })
}

/// The ordinary average, for the measurements where no outlier is expected.
fn mean(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    Some(values.iter().sum::<f64>() / values.len() as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures;
    use crate::pack::Fingerprint;

    fn book(rated: Option<u32>) -> PackBook {
        let mut book = PackBook::new();
        book.put(Pack {
            rated_mah: rated,
            ..Pack::new("lihv-6s".into(), Fingerprint::new("LiHV", 6), 1_000)
        });
        book
    }

    /// Ten charges of a 1250 mAh pack, a week apart, each from twenty per cent.
    fn ten_charges() -> Vec<Session> {
        (0..10)
            .map(|n| {
                fixtures::charge(
                    &format!("c1-{n}"),
                    1_000 + i64::from(n) * 604_800,
                    20,
                    1_000,
                    2_400,
                )
            })
            .collect()
    }

    #[test]
    fn a_pack_charged_ten_times_reports_ten_charges() {
        let rollup = Rollup::build(&book(None), &ten_charges());
        let pack = rollup.pack("lihv-6s").unwrap();
        assert_eq!(pack.charges, 10);
        assert_eq!(pack.interrupted, 0);
        assert_eq!(pack.total_charge_mah, 10_000);
        assert_eq!(pack.average_charge_mah, Some(1_000));
        assert_eq!(pack.median_charge_s, Some(2_400));
        assert_eq!(rollup.sessions, 10);
    }

    #[test]
    fn cycles_count_charge_moved_rather_than_times_plugged_in() {
        // Twenty top ups of a quarter of the pack are five cycles of wear,
        // not twenty. This is the whole reason the number exists.
        let topups: Vec<Session> = (0..20)
            .map(|n| {
                let mut session = fixtures::charge(
                    &format!("c1-top-{n}"),
                    1_000 + i64::from(n) * 86_400,
                    75,
                    312,
                    600,
                );
                session.start_soc = Some(75);
                session
            })
            .collect();

        let rollup = Rollup::build(&book(Some(1_250)), &topups);
        let pack = rollup.pack("lihv-6s").unwrap();
        assert_eq!(pack.charges, 20);
        let cycles = pack.equivalent_cycles.unwrap();
        assert!((cycles - 4.99).abs() < 0.05, "{cycles} cycles");
    }

    #[test]
    fn capacity_is_measured_from_charge_moved_over_the_span_filled() {
        let rollup = Rollup::build(&book(None), &ten_charges());
        let pack = rollup.pack("lihv-6s").unwrap();
        // 1000 mAh over eighty points of charge is a 1250 mAh pack.
        assert_eq!(pack.capacity_mah, Some(1_250));
        assert_eq!(pack.capacity_first_mah, Some(1_250));
        assert_eq!(pack.health_percent, Some(100));
        assert!(!pack.health_against_rating);
    }

    #[test]
    fn a_pack_losing_capacity_shows_it() {
        // Ten charges, each returning a little less for the same span.
        let fading: Vec<Session> = (0..10u32)
            .map(|n| {
                fixtures::charge(
                    &format!("c1-{n}"),
                    1_000 + i64::from(n) * 604_800,
                    20,
                    1_000 - n * 20,
                    2_400,
                )
            })
            .collect();

        let rollup = Rollup::build(&book(Some(1_250)), &fading);
        let pack = rollup.pack("lihv-6s").unwrap();
        let (first, now) = (pack.capacity_first_mah.unwrap(), pack.capacity_mah.unwrap());
        assert!(now < first, "{now} should be under {first}");
        // Measured against the label, because one was given.
        assert!(pack.health_against_rating);
        assert!(
            (85..=95).contains(&pack.health_percent.unwrap()),
            "{:?}",
            pack.health_percent
        );
        // And the points are there to plot, oldest first.
        assert_eq!(pack.points.len(), 10);
        assert!(pack.points.windows(2).all(|pair| pair[0].at < pair[1].at));
        assert!(pack.points[0].capacity_mah > pack.points[9].capacity_mah);
    }

    #[test]
    fn a_label_capacity_beats_the_earliest_measurement_as_a_yardstick() {
        // The pack was already worn when the record began. Measured against
        // its own first reading it looks perfect; against the label it does
        // not, and the label is the truth.
        let worn: Vec<Session> = (0..6)
            .map(|n| {
                fixtures::charge(
                    &format!("c1-{n}"),
                    1_000 + i64::from(n) * 604_800,
                    20,
                    800,
                    2_400,
                )
            })
            .collect();

        assert_eq!(
            Rollup::build(&book(None), &worn)
                .pack("lihv-6s")
                .unwrap()
                .health_percent,
            Some(100)
        );
        assert_eq!(
            Rollup::build(&book(Some(1_250)), &worn)
                .pack("lihv-6s")
                .unwrap()
                .health_percent,
            Some(80)
        );
    }

    #[test]
    fn interrupted_charges_are_kept_and_kept_out_of_the_averages() {
        let mut sessions = ten_charges();
        for n in 0..5 {
            let mut yanked = fixtures::charge(
                &format!("c1-yank-{n}"),
                7_000_000 + i64::from(n) * 600,
                20,
                80,
                200,
            );
            yanked.complete = false;
            yanked.end_soc = Some(26);
            sessions.push(yanked);
        }

        let rollup = Rollup::build(&book(None), &sessions);
        let pack = rollup.pack("lihv-6s").unwrap();
        assert_eq!(pack.charges, 10, "only the ones that finished");
        assert_eq!(pack.interrupted, 5);
        assert_eq!(pack.average_charge_mah, Some(1_000), "unmoved by the yanks");
        assert_eq!(pack.median_charge_s, Some(2_400));
        assert_eq!(pack.capacity_mah, Some(1_250));
        // They still appear on the chart, marked for what they were.
        assert_eq!(pack.points.len(), 15);
        assert_eq!(
            pack.points.iter().filter(|point| !point.complete).count(),
            5
        );
    }

    #[test]
    fn a_run_still_in_progress_is_left_out_entirely() {
        let mut sessions = ten_charges();
        sessions.push(fixtures::open(20, 55, 800));
        let rollup = Rollup::build(&book(None), &sessions);
        assert_eq!(rollup.sessions, 10);
        assert_eq!(rollup.pack("lihv-6s").unwrap().points.len(), 10);
    }

    #[test]
    fn resistance_is_averaged_across_the_cells_that_were_measured() {
        // Tenths of a milliohm on the wire. A cell reading zero was not
        // measured, and averaging it in would flatter the pack.
        assert_eq!(mean_resistance(&[100, 100, 100]), Some(10.0));
        assert_eq!(mean_resistance(&[100, 0, 0]), Some(10.0));
        // Reported to a tenth, the resolution the charger actually has.
        assert_eq!(mean_resistance(&[151, 157, 136, 146, 187, 136]), Some(15.2));
        assert_eq!(mean_resistance(&[]), None);
        assert_eq!(mean_resistance(&[0, 0]), None);

        let rollup = Rollup::build(&book(None), &ten_charges());
        let pack = rollup.pack("lihv-6s").unwrap();
        let resistance = pack.resistance_mohm.unwrap();
        assert!((resistance - 9.6).abs() < 0.01, "{resistance} mohm");
    }

    #[test]
    fn rising_resistance_is_visible_against_where_it_started() {
        let ageing: Vec<Session> = (0..10u32)
            .map(|n| {
                let mut session = fixtures::charge(
                    &format!("c1-{n}"),
                    1_000 + i64::from(n) * 604_800,
                    20,
                    1_000,
                    2_400,
                );
                session.end_resistance_tenths_mohm = vec![95 + n * 4; 6];
                session
            })
            .collect();

        let rollup = Rollup::build(&book(None), &ageing);
        let pack = rollup.pack("lihv-6s").unwrap();
        assert!(pack.resistance_mohm.unwrap() > pack.resistance_first_mohm.unwrap());
    }

    #[test]
    fn two_packs_keep_their_histories_apart() {
        let mut book = PackBook::new();
        book.put(Pack::new(
            "lihv-6s".into(),
            Fingerprint::new("LiHV", 6),
            1_000,
        ));
        book.put(Pack::new(
            "lipo-4s".into(),
            Fingerprint::new("LiPo", 4),
            1_000,
        ));

        let mut sessions = ten_charges();
        let mut other = fixtures::charge("c2-1", 9_000_000, 30, 600, 1_500);
        other.pack = Some("lipo-4s".to_string());
        other.fingerprint = Fingerprint::new("LiPo", 4);
        sessions.push(other);

        let rollup = Rollup::build(&book, &sessions);
        assert_eq!(rollup.packs.len(), 2);
        assert_eq!(rollup.pack("lihv-6s").unwrap().charges, 10);
        assert_eq!(rollup.pack("lipo-4s").unwrap().charges, 1);
        assert_eq!(rollup.total_charge_mah, 10_600);
        // Most recently charged first.
        assert_eq!(rollup.packs[0].pack, "lipo-4s");
    }

    #[test]
    fn a_pack_with_no_runs_at_all_is_not_listed() {
        let mut book = book(None);
        book.put(Pack::new(
            "lipo-4s".into(),
            Fingerprint::new("LiPo", 4),
            1_000,
        ));
        let rollup = Rollup::build(&book, &ten_charges());
        assert_eq!(rollup.packs.len(), 1);
    }

    #[test]
    fn the_middle_value_is_taken_rather_than_the_mean() {
        assert_eq!(median(&[]), None);
        assert_eq!(median(&[7]), Some(7));
        assert_eq!(median(&[3, 1, 2]), Some(2));
        assert_eq!(median(&[1, 2, 3, 4]), Some(3));
        // One wild run does not move it, which a mean would not survive.
        assert_eq!(median(&[100, 101, 102, 103, 9_000]), Some(102));
    }
}
