//! One run, from the moment a program starts to the moment it stops.
//!
//! # What makes a session
//!
//! Not the wall clock, and not the agent's own view of events. The charger
//! keeps its own clock for the run in progress and reports it in every status
//! frame, and that clock is the authority here. A run is the stretch over
//! which that clock only goes forwards.
//!
//! Leaning on it buys three things that wall clock timing cannot. The agent
//! can be restarted in the middle of a charge and pick the same run back up.
//! The Bluetooth link can drop for a minute, as it does, without the record
//! splitting one charge into two. And a pack pulled off and put straight back
//! on starts a genuinely new session, because the charger zeroes its clock
//! even though nothing visible changed.
//!
//! # What a finished session keeps
//!
//! Enough to never need the raw samples again. The totals, the extremes, and
//! a curve of state of charge against elapsed time, which is a hundred or so
//! pairs of small numbers. That curve is what makes the next charge of the
//! same pack predictable, so it is worth keeping forever even once the
//! per sample log has been pruned.

use serde::{Deserialize, Serialize};

use crate::pack::Fingerprint;
use crate::reading::{Kind, Reading, RunState};

/// How long a channel may go unheard before its run is written off.
///
/// Longer than any ordinary gap in polling and shorter than a charge. The
/// case it exists for is the charger being switched off mid run: nothing
/// arrives to close the session, and without this it would sit open forever
/// and swallow the next unrelated run.
const SILENCE_S: i64 = 600;

/// How often the run is sampled into its own trace.
const TRACE_EVERY_S: u32 = 60;

/// The longest gap that may contribute to the energy total.
///
/// Energy is integrated from power against the time between readings, so a
/// laptop that slept for six hours would otherwise bill the pack for six
/// hours at the last power seen. Capping the step loses a little accuracy
/// across a real gap and prevents a nonsense total.
const MAX_STEP_S: i64 = 300;

/// A run, finished or in progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    /// Stable identifier, built from the channel and the moment the charger's
    /// own clock says the run began.
    pub id: String,
    /// Which pack, once something has decided. See [`crate::pack`].
    pub pack: Option<String>,
    /// Which channel, counting from one as the front panel does.
    pub channel: u8,
    /// What the run was for.
    pub kind: Kind,
    /// Chemistry and cell count, as seen.
    pub fingerprint: Fingerprint,
    /// When the run began, in seconds since the epoch.
    pub started: i64,
    /// When it was last heard from.
    pub updated: i64,
    /// When it stopped, if it has.
    pub ended: Option<i64>,
    /// Whether the charger finished of its own accord.
    ///
    /// The difference between a charge that completed and one that was
    /// interrupted matters to every number computed from it. An interrupted
    /// charge says nothing about how long a full charge takes and nothing
    /// about the pack's capacity, so it is kept and then excluded.
    pub complete: bool,
    /// Whether the run was already under way when it was first seen.
    ///
    /// A resumed run is missing its early samples, so its capacity figure is
    /// a lower bound rather than a measurement.
    pub resumed: bool,
    /// The current the program was set to, in milliamps.
    pub target_ma: Option<u32>,
    /// The voltage the program was aiming at, in millivolts.
    pub target_mv: Option<u32>,
    /// State of charge when first seen.
    pub start_soc: Option<u8>,
    /// State of charge when last seen.
    pub end_soc: Option<u8>,
    /// Pack voltage when first seen, in millivolts.
    pub start_pack_mv: Option<u32>,
    /// Pack voltage when last seen, in millivolts.
    pub end_pack_mv: Option<u32>,
    /// Charge moved, in milliamp hours, as the charger counted it.
    pub charge_mah: Option<u32>,
    /// Energy moved, in milliwatt hours, integrated from power.
    pub energy_mwh: Option<u64>,
    /// How long the run took, in seconds, by the charger's own clock.
    pub duration_s: Option<u32>,
    /// The highest current seen, in milliamps.
    pub peak_current_ma: Option<i32>,
    /// The highest temperature seen, in tenths of a degree.
    pub peak_temp_dc: Option<i16>,
    /// The widest the cells ever got, in millivolts.
    pub max_spread_mv: Option<u32>,
    /// The spread at the end, in millivolts.
    ///
    /// The one that says whether the pack is balanced, as opposed to the
    /// maximum, which says how far out it went while working.
    pub end_spread_mv: Option<u32>,
    /// Per cell internal resistance at the end, in tenths of a milliohm.
    pub end_resistance_tenths_mohm: Vec<u32>,
    /// How many readings went into this.
    pub samples: u32,
    /// A thinned record of the run itself, for drawing it later.
    ///
    /// One point a minute rather than one per reading. Polling can be far
    /// faster than that to hold the Bluetooth link open, and nothing anybody
    /// plots from a forty minute charge is improved by two thousand points.
    #[serde(default)]
    pub trace: Vec<TracePoint>,
    /// State of charge against the charger's clock, one pair per percent.
    ///
    /// The first time each percentage was seen. This is what makes a time
    /// remaining estimate possible, and it survives pruning of the raw
    /// samples because it is small enough to keep for the life of the pack.
    pub curve: Vec<(u8, u32)>,
}

impl Session {
    /// How long the run lasted, preferring the charger's clock.
    ///
    /// The charger counts from the moment it started working. Wall clock
    /// timing counts from the moment this program noticed, which is the same
    /// thing only when nothing was restarted.
    pub fn seconds(&self) -> Option<u32> {
        self.duration_s.or_else(|| {
            let ended = self.ended?;
            u32::try_from(ended.saturating_sub(self.started)).ok()
        })
    }

    /// How many points of charge the run put in or took out.
    pub fn soc_span(&self) -> Option<u8> {
        let (start, end) = (self.start_soc?, self.end_soc?);
        Some(end.abs_diff(start))
    }

    /// The pack's capacity as this run measured it, in milliamp hours.
    ///
    /// Charge moved divided by the fraction of the pack it moved. Only
    /// meaningful on a complete run that covered a decent span: twenty points
    /// of charge measured to the nearest percent carries an error of ten per
    /// cent before anything else goes wrong, so a short top up is refused
    /// rather than averaged in.
    pub fn measured_capacity_mah(&self) -> Option<u32> {
        if !self.complete || self.resumed || self.kind != Kind::Charge {
            return None;
        }
        let span = self.soc_span()?;
        if span < 25 {
            return None;
        }
        let moved = self.charge_mah?;
        if moved == 0 {
            return None;
        }
        Some((u64::from(moved) * 100 / u64::from(span)) as u32)
    }

    /// Seconds from a given state of charge to the end of the run.
    ///
    /// Reads straight off the curve. Returns nothing where the run never
    /// passed that point, which is the honest answer: a charge that started
    /// at sixty per cent says nothing about how long the climb from twenty
    /// would have taken.
    pub fn remaining_from(&self, soc: u8) -> Option<u32> {
        let total = self.seconds()?;
        let reached = self
            .curve
            .iter()
            .find(|(at, _)| *at >= soc)
            .map(|(_, elapsed)| *elapsed)?;
        Some(total.saturating_sub(reached))
    }

    /// The charger's clock when the run first reached a state of charge.
    pub fn elapsed_at(&self, soc: u8) -> Option<u32> {
        self.curve
            .iter()
            .find(|(at, _)| *at >= soc)
            .map(|(_, elapsed)| *elapsed)
    }
}

/// One moment of a run, kept so the run can be drawn after it has finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TracePoint {
    /// The charger's clock, in seconds.
    pub elapsed_s: u32,
    /// Pack voltage in millivolts.
    pub pack_mv: Option<u32>,
    /// Current in milliamps.
    pub current_ma: Option<i32>,
    /// Temperature in tenths of a degree.
    pub temp_dc: Option<i16>,
    /// State of charge, as a percentage.
    pub soc_percent: Option<u8>,
    /// The gap between the highest and lowest cell, in millivolts.
    pub spread_mv: Option<u32>,
}

/// Where a change left a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// The run has just started.
    Opened,
    /// The run is going on.
    Running,
    /// The run has stopped.
    Closed,
}

/// A session the caller may want to write down.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// The session as it now stands.
    pub session: Session,
    /// What just happened to it.
    pub phase: Phase,
}

/// A run being watched.
#[derive(Debug, Clone)]
struct Open {
    session: Session,
    /// The charger's clock at the last reading, to spot a run restarting.
    last_elapsed: Option<u32>,
    /// Running energy total in milliwatt seconds, divided down on close.
    mw_seconds: u64,
}

/// Turns a stream of readings into sessions.
///
/// Sans IO on purpose: it holds no files and no clock of its own, so the
/// whole of the awkward reasoning about restarts, dropped links and runs that
/// end without saying so can be tested from a list of made up readings.
#[derive(Debug, Clone, Default)]
pub struct Recorder {
    open: Vec<Open>,
}

impl Recorder {
    /// A recorder watching nothing.
    pub fn new() -> Self {
        Recorder::default()
    }

    /// A recorder that picks up runs left open by a previous process.
    ///
    /// This is what makes a restart invisible. The sessions come back off
    /// disk with their identifiers and their curves, and the next reading
    /// from the charger continues them rather than starting a duplicate.
    pub fn resuming(sessions: Vec<Session>) -> Self {
        let open = sessions
            .into_iter()
            .filter(|session| session.ended.is_none())
            .map(|session| Open {
                last_elapsed: session.duration_s,
                mw_seconds: session.energy_mwh.unwrap_or(0) * 3_600,
                session,
            })
            .collect();
        Recorder { open }
    }

    /// Every run currently in progress.
    pub fn in_progress(&self) -> impl Iterator<Item = &Session> {
        self.open.iter().map(|open| &open.session)
    }

    /// The run in progress on a channel, if there is one.
    pub fn on_channel(&self, channel: u8) -> Option<&Session> {
        self.open
            .iter()
            .find(|open| open.session.channel == channel)
            .map(|open| &open.session)
    }

    /// Say which pack the run on a channel belongs to.
    ///
    /// The recorder itself has no idea: it watches a socket, and deciding
    /// which battery is in that socket is somebody else's job. This is how
    /// that decision reaches the run that is still being written.
    pub fn set_pack(&mut self, channel: u8, pack: String) {
        if let Some(open) = self
            .open
            .iter_mut()
            .find(|open| open.session.channel == channel)
        {
            open.session.pack = Some(pack);
        }
    }

    /// Take in one reading.
    pub fn observe(&mut self, reading: &Reading) -> Vec<Change> {
        let mut changes = Vec::new();
        let held = self
            .open
            .iter()
            .position(|open| open.session.channel == reading.channel);

        match (held, reading.state) {
            // A run is going on and the charger is still working.
            (Some(at), state) if state.is_running() => {
                let continues = self.continues(at, reading);
                if continues {
                    let open = &mut self.open[at];
                    absorb(open, reading);
                    changes.push(Change {
                        session: open.session.clone(),
                        phase: Phase::Running,
                    });
                } else {
                    // The clock went backwards or the program changed, so the
                    // old run is over whatever the charger is doing now.
                    changes.push(self.close(at, reading.at, false));
                    if let Some(change) = self.start(reading) {
                        changes.push(change);
                    }
                }
            }
            // The charger says it finished. Take the reading, then stop: a
            // completion frame carries the final totals.
            (Some(at), RunState::Done) => {
                let open = &mut self.open[at];
                absorb(open, reading);
                changes.push(self.close(at, reading.at, true));
            }
            // Idle, faulted or unreadable. The run stopped without finishing,
            // and the reading carries no pack to record.
            (Some(at), _) => {
                changes.push(self.close(at, reading.at, false));
            }
            // Nothing was running and now something is.
            (None, state) if state.is_running() => {
                if let Some(change) = self.start(reading) {
                    changes.push(change);
                }
            }
            (None, _) => {}
        }

        changes
    }

    /// Close runs that have gone quiet.
    ///
    /// Nothing arrives to end a session when the charger is switched off
    /// mid charge, so the caller passes the time along and anything that has
    /// not been heard from is written off as interrupted.
    pub fn tick(&mut self, now: i64) -> Vec<Change> {
        let stale: Vec<usize> = self
            .open
            .iter()
            .enumerate()
            .filter(|(_, open)| now.saturating_sub(open.session.updated) > SILENCE_S)
            .map(|(at, _)| at)
            .collect();
        // Backwards, so removing one does not shift the next.
        stale
            .into_iter()
            .rev()
            .map(|at| {
                let last = self.open[at].session.updated;
                self.close(at, last, false)
            })
            .collect()
    }

    /// Whether a reading belongs to the run already open on its channel.
    fn continues(&self, at: usize, reading: &Reading) -> bool {
        let open = &self.open[at];
        if Some(open.session.kind) != reading.state.kind() {
            return false;
        }
        match (open.last_elapsed, reading.elapsed_s) {
            // The ordinary case: the charger's clock has gone forwards, or
            // stood still between two readings taken inside the same second.
            (Some(before), Some(now)) => now >= before,
            // The charger stopped reporting a clock. Nothing says the run
            // ended, so keep it rather than inventing a split.
            (Some(_), None) => true,
            // No clock to compare against yet.
            (None, _) => true,
        }
    }

    /// Open a run for a reading, if the reading describes one.
    fn start(&mut self, reading: &Reading) -> Option<Change> {
        let kind = reading.state.kind()?;
        let elapsed = reading.elapsed_s.unwrap_or(0);
        let started = reading.at - i64::from(elapsed);
        let fingerprint = Fingerprint::new(&reading.chemistry, reading.cells);

        let mut open = Open {
            session: Session {
                id: format!("c{}-{}", reading.channel, started),
                pack: None,
                channel: reading.channel,
                kind,
                fingerprint,
                started,
                updated: reading.at,
                ended: None,
                complete: false,
                // A run that was already a minute old when first seen lost
                // its beginning, and every total computed from it is short by
                // whatever happened before.
                resumed: elapsed > 60,
                target_ma: reading.target_ma,
                target_mv: reading.target_mv,
                start_soc: reading.soc_percent,
                end_soc: reading.soc_percent,
                start_pack_mv: reading.pack_mv,
                end_pack_mv: reading.pack_mv,
                charge_mah: reading.charge_mah,
                energy_mwh: None,
                duration_s: reading.elapsed_s,
                peak_current_ma: reading.current_ma,
                peak_temp_dc: reading.temp_dc,
                max_spread_mv: reading.spread_mv,
                end_spread_mv: reading.spread_mv,
                end_resistance_tenths_mohm: reading.resistance_tenths_mohm.clone(),
                samples: 1,
                curve: Vec::new(),
                trace: Vec::new(),
            },
            last_elapsed: reading.elapsed_s,
            mw_seconds: 0,
        };
        if let (Some(soc), Some(elapsed)) = (reading.soc_percent, reading.elapsed_s) {
            open.session.curve.push((soc, elapsed));
        }
        open.session.trace.push(trace_point(reading));

        let session = open.session.clone();
        self.open.push(open);
        Some(Change {
            session,
            phase: Phase::Opened,
        })
    }

    /// Stop watching a run and hand it back finished.
    fn close(&mut self, at: usize, ended: i64, complete: bool) -> Change {
        let mut open = self.open.remove(at);
        open.session.ended = Some(ended.max(open.session.updated));
        open.session.complete = complete;
        if open.mw_seconds > 0 {
            open.session.energy_mwh = Some(open.mw_seconds / 3_600);
        }
        Change {
            session: open.session,
            phase: Phase::Closed,
        }
    }
}

/// Fold one reading into the run it belongs to.
fn absorb(open: &mut Open, reading: &Reading) {
    let session = &mut open.session;

    // Energy first, because it needs the gap since the last reading and the
    // rest of this function moves the clock on.
    let step = reading
        .at
        .saturating_sub(session.updated)
        .clamp(0, MAX_STEP_S);
    if let (Some(mv), Some(ma)) = (reading.pack_mv, reading.current_ma) {
        let milliwatts = i64::from(mv) * i64::from(ma) / 1_000;
        if milliwatts > 0 {
            open.mw_seconds = open
                .mw_seconds
                .saturating_add((milliwatts * step).unsigned_abs());
        }
    }

    session.updated = reading.at;
    session.samples = session.samples.saturating_add(1);

    if let Some(elapsed) = reading.elapsed_s {
        open.last_elapsed = Some(elapsed);
        session.duration_s = Some(elapsed);
    }
    if reading.soc_percent.is_some() {
        session.end_soc = reading.soc_percent;
        if session.start_soc.is_none() {
            session.start_soc = reading.soc_percent;
        }
    }
    if reading.pack_mv.is_some() {
        session.end_pack_mv = reading.pack_mv;
        if session.start_pack_mv.is_none() {
            session.start_pack_mv = reading.pack_mv;
        }
    }
    // The charger counts charge up over the run, so the last word is the
    // total. Taking the maximum rather than the latest guards against a frame
    // that arrives with the field missing or reset.
    if let Some(mah) = reading.charge_mah {
        session.charge_mah = Some(session.charge_mah.unwrap_or(0).max(mah));
    }
    if let Some(ma) = reading.current_ma {
        session.peak_current_ma = Some(session.peak_current_ma.unwrap_or(i32::MIN).max(ma));
    }
    if let Some(temp) = reading.temp_dc {
        session.peak_temp_dc = Some(session.peak_temp_dc.unwrap_or(i16::MIN).max(temp));
    }
    if let Some(spread) = reading.spread_mv {
        session.max_spread_mv = Some(session.max_spread_mv.unwrap_or(0).max(spread));
        session.end_spread_mv = Some(spread);
    }
    if !reading.resistance_tenths_mohm.is_empty() {
        session
            .end_resistance_tenths_mohm
            .clone_from(&reading.resistance_tenths_mohm);
    }
    if session.target_ma.is_none() {
        session.target_ma = reading.target_ma;
    }
    if session.target_mv.is_none() {
        session.target_mv = reading.target_mv;
    }
    if reading.cells > 0 && session.fingerprint.cells == 0 {
        session.fingerprint = Fingerprint::new(&reading.chemistry, reading.cells);
    }

    // One pair per percentage, the first time it is reached. A charge that
    // sits at the same percentage for ten minutes contributes one point, not
    // twenty, which is what makes the curve a fixed small size.
    if let (Some(soc), Some(elapsed)) = (reading.soc_percent, reading.elapsed_s) {
        if !session.curve.iter().any(|(at, _)| *at == soc) {
            session.curve.push((soc, elapsed));
            session.curve.sort_unstable();
        }
    }

    // The trace is thinned to a point a minute. The link is polled every few
    // seconds to keep it alive, and keeping all of that would store several
    // hundred times what any drawing of it could use.
    let last = session.trace.last().map(|point| point.elapsed_s);
    let now = reading.elapsed_s.unwrap_or(0);
    if last.is_none_or(|before| now >= before + TRACE_EVERY_S) {
        session.trace.push(trace_point(reading));
    }
}

/// One reading reduced to the fields worth drawing.
fn trace_point(reading: &Reading) -> TracePoint {
    TracePoint {
        elapsed_s: reading.elapsed_s.unwrap_or(0),
        pack_mv: reading.pack_mv,
        current_ma: reading.current_ma,
        temp_dc: reading.temp_dc,
        soc_percent: reading.soc_percent,
        spread_mv: reading.spread_mv,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One charging reading, with the fields the recorder actually reads.
    fn charging(at: i64, elapsed: u32, soc: u8, mah: u32) -> Reading {
        Reading {
            at,
            channel: 1,
            state: RunState::Charging,
            chemistry: "LiHV".to_string(),
            set_cells: Some(6),
            cells: 6,
            pack_mv: Some(22_000 + u32::from(soc) * 30),
            current_ma: Some(2_000),
            charge_mah: Some(mah),
            elapsed_s: Some(elapsed),
            soc_percent: Some(soc),
            temp_dc: Some(240),
            spread_mv: Some(12),
            resistance_tenths_mohm: vec![95, 98, 91, 99, 94, 96],
            target_ma: Some(2_000),
            target_mv: Some(25_200),
        }
    }

    fn idle(at: i64) -> Reading {
        Reading {
            at,
            channel: 1,
            state: RunState::Idle,
            ..Reading::default()
        }
    }

    /// A charge from 20 per cent to full, one reading a minute.
    fn full_charge(start: i64) -> Vec<Reading> {
        let mut readings = Vec::new();
        for step in 0..=40u32 {
            let soc = 20 + u8::try_from(step * 2).unwrap();
            readings.push(charging(
                start + i64::from(step) * 60,
                step * 60,
                soc.min(100),
                step * 25,
            ));
        }
        let mut done = charging(start + 2_460, 2_460, 100, 1_000);
        done.state = RunState::Done;
        readings.push(done);
        readings
    }

    fn run(readings: &[Reading]) -> (Recorder, Vec<Change>) {
        let mut recorder = Recorder::new();
        let mut changes = Vec::new();
        for reading in readings {
            changes.extend(recorder.observe(reading));
        }
        (recorder, changes)
    }

    fn closed(changes: &[Change]) -> Vec<Session> {
        changes
            .iter()
            .filter(|change| change.phase == Phase::Closed)
            .map(|change| change.session.clone())
            .collect()
    }

    #[test]
    fn a_charge_becomes_one_session_with_its_totals() {
        let (recorder, changes) = run(&full_charge(1_000));
        let finished = closed(&changes);

        assert_eq!(finished.len(), 1, "one charge should make one session");
        let session = &finished[0];
        assert!(session.complete, "the charger said it finished");
        assert!(!session.resumed);
        assert_eq!(session.kind, Kind::Charge);
        assert_eq!(session.channel, 1);
        assert_eq!(session.start_soc, Some(20));
        assert_eq!(session.end_soc, Some(100));
        assert_eq!(session.charge_mah, Some(1_000));
        assert_eq!(session.duration_s, Some(2_460));
        assert_eq!(session.seconds(), Some(2_460));
        assert_eq!(session.fingerprint, Fingerprint::new("LiHV", 6));
        assert_eq!(session.target_ma, Some(2_000));
        assert_eq!(session.end_spread_mv, Some(12));
        assert_eq!(session.end_resistance_tenths_mohm.len(), 6);
        // Nothing is left watching the channel.
        assert!(recorder.on_channel(1).is_none());
    }

    #[test]
    fn the_charger_clock_rather_than_the_wall_clock_times_the_run() {
        // A reading arrives late, as it does when a poll is slow. The run is
        // still as long as the charger says, not as long as the gap looks.
        let mut readings = full_charge(1_000);
        for (index, reading) in readings.iter_mut().enumerate() {
            if index > 20 {
                reading.at += 900;
            }
        }
        let (_, changes) = run(&readings);
        assert_eq!(closed(&changes)[0].duration_s, Some(2_460));
    }

    #[test]
    fn an_interrupted_charge_is_kept_and_marked_incomplete() {
        let mut readings = full_charge(1_000);
        readings.truncate(10);
        readings.push(idle(1_000 + 600));

        let finished = closed(&run(&readings).1);
        assert_eq!(finished.len(), 1);
        assert!(!finished[0].complete, "the pack was pulled off");
        assert_eq!(finished[0].end_soc, Some(38));
        // An incomplete run cannot measure capacity, whatever else it holds.
        assert_eq!(finished[0].measured_capacity_mah(), None);
    }

    #[test]
    fn a_pack_put_straight_back_on_starts_a_second_session() {
        // The charger zeroes its clock, which is the only sign that anything
        // happened: both runs are charging, on the same channel, back to back.
        let mut readings = full_charge(1_000);
        readings.truncate(5);
        readings.extend(
            (0..5u32).map(|step| charging(1_300 + i64::from(step) * 60, step * 60, 40, step * 25)),
        );

        let finished = closed(&run(&readings).1);
        assert_eq!(
            finished.len(),
            1,
            "the first run closes when the clock resets"
        );
        assert!(!finished[0].complete);
    }

    #[test]
    fn a_dropped_link_does_not_split_one_charge_in_two() {
        // Five minutes of nothing, then the charger is back with its clock
        // still counting. That is one charge, not two.
        let mut readings = full_charge(1_000);
        readings.retain(|reading| {
            let elapsed = reading.elapsed_s.unwrap_or(0);
            !(300..=600).contains(&elapsed)
        });

        let finished = closed(&run(&readings).1);
        assert_eq!(finished.len(), 1);
        assert!(finished[0].complete);
        assert_eq!(finished[0].duration_s, Some(2_460));
    }

    #[test]
    fn a_restart_mid_charge_picks_the_same_session_back_up() {
        let readings = full_charge(1_000);
        let (first, changes) = run(&readings[..15]);
        let carried: Vec<Session> = first.in_progress().cloned().collect();
        assert_eq!(carried.len(), 1);
        let id = carried[0].id.clone();
        assert!(closed(&changes).is_empty());

        // A new process, seeded from what was on disk.
        let mut second = Recorder::resuming(carried);
        let mut later = Vec::new();
        for reading in &readings[15..] {
            later.extend(second.observe(reading));
        }

        let finished = closed(&later);
        assert_eq!(finished.len(), 1);
        assert_eq!(finished[0].id, id, "the same run, not a duplicate");
        assert!(finished[0].complete);
        assert_eq!(
            finished[0].start_soc,
            Some(20),
            "the early readings survived"
        );
    }

    #[test]
    fn a_run_already_under_way_when_first_seen_is_marked_resumed() {
        let readings = full_charge(1_000);
        let finished = closed(&run(&readings[10..]).1);
        assert_eq!(finished.len(), 1);
        assert!(finished[0].resumed);
        assert_eq!(finished[0].measured_capacity_mah(), None);
    }

    #[test]
    fn a_charger_switched_off_mid_run_is_written_off() {
        let readings = full_charge(1_000);
        let (mut recorder, _) = run(&readings[..10]);
        assert!(recorder.on_channel(1).is_some());

        assert!(
            recorder.tick(1_000 + 540).is_empty(),
            "nine minutes is a gap"
        );
        let finished: Vec<Session> = recorder
            .tick(1_000 + 5_000)
            .into_iter()
            .map(|change| change.session)
            .collect();
        assert_eq!(finished.len(), 1);
        assert!(!finished[0].complete);
        assert!(recorder.on_channel(1).is_none());
    }

    #[test]
    fn the_two_channels_run_their_own_sessions() {
        let mut recorder = Recorder::new();
        for reading in full_charge(1_000) {
            recorder.observe(&reading);
            let mut other = charging(reading.at, reading.elapsed_s.unwrap_or(0), 50, 100);
            other.channel = 2;
            recorder.observe(&other);
        }
        // Channel one finished; channel two never did.
        assert!(recorder.on_channel(1).is_none());
        assert_eq!(recorder.on_channel(2).map(|s| s.channel), Some(2));
    }

    #[test]
    fn capacity_comes_from_charge_moved_over_the_span_it_covered() {
        let finished = closed(&run(&full_charge(1_000)).1);
        // 1000 mAh put in over 80 points of charge is a 1250 mAh pack.
        assert_eq!(finished[0].measured_capacity_mah(), Some(1_250));
        assert_eq!(finished[0].soc_span(), Some(80));
    }

    #[test]
    fn a_short_top_up_refuses_to_guess_at_capacity() {
        // Ten points of charge, measured to the nearest percent, cannot say
        // what the pack holds. Better to decline than to publish noise.
        let readings: Vec<Reading> = (0..=5u32)
            .map(|step| {
                charging(
                    1_000 + i64::from(step) * 60,
                    step * 60,
                    90 + u8::try_from(step).unwrap() * 2,
                    step * 20,
                )
            })
            .collect();
        let mut done = readings.last().unwrap().clone();
        done.state = RunState::Done;
        let mut all = readings;
        all.push(done);

        let finished = closed(&run(&all).1);
        assert_eq!(finished[0].measured_capacity_mah(), None);
    }

    #[test]
    fn the_curve_holds_one_point_per_percent_and_answers_time_remaining() {
        let finished = closed(&run(&full_charge(1_000)).1);
        let session = &finished[0];

        // Forty one readings covering forty one distinct percentages.
        assert_eq!(session.curve.len(), 41);
        assert!(session.curve.windows(2).all(|pair| pair[0].0 < pair[1].0));

        // Halfway up, half the time is left, give or take the step.
        assert_eq!(session.elapsed_at(60), Some(1_200));
        assert_eq!(session.remaining_from(60), Some(1_260));
        // Reaching a hundred per cent is not the end of the charge. The
        // charger held on for another minute before calling it done, which is
        // the constant voltage tail, and an estimate that ignored it would
        // always promise a finish it could not deliver.
        assert_eq!(session.remaining_from(100), Some(60));
        // The run never went below twenty, so the earliest point it can speak
        // for is the one it started at.
        assert_eq!(session.elapsed_at(10), Some(0));
    }

    #[test]
    fn energy_survives_a_machine_that_went_to_sleep() {
        // A six hour gap must not bill the pack for six hours of charging.
        let mut readings = full_charge(1_000);
        for reading in readings.iter_mut().skip(20) {
            reading.at += 21_600;
        }
        let finished = closed(&run(&readings).1);
        let energy = finished[0].energy_mwh.unwrap();
        // Roughly 2 A at about 24 V for forty minutes is some tens of watt
        // hours. Anything near the six hour figure would be hundreds.
        assert!(
            (20_000..90_000).contains(&energy),
            "{energy} mWh is not a plausible total"
        );
    }

    #[test]
    fn a_discharge_is_its_own_kind_of_session() {
        let mut readings: Vec<Reading> = (0..=10u32)
            .map(|step| {
                let mut reading = charging(
                    1_000 + i64::from(step) * 60,
                    step * 60,
                    100 - u8::try_from(step).unwrap() * 5,
                    step * 30,
                );
                reading.state = RunState::Discharging;
                reading.current_ma = Some(-1_000);
                reading
            })
            .collect();
        readings.push(idle(1_000 + 700));

        let finished = closed(&run(&readings).1);
        assert_eq!(finished[0].kind, Kind::Discharge);
        // Capacity is a charge measurement, so a discharge declines to give one.
        assert_eq!(finished[0].measured_capacity_mah(), None);
    }

    #[test]
    fn switching_from_charging_to_discharging_ends_the_run() {
        let mut readings = full_charge(1_000);
        readings.truncate(6);
        let mut turned = charging(1_400, 400, 32, 160);
        turned.state = RunState::Discharging;
        readings.push(turned);

        let changes = run(&readings).1;
        let finished = closed(&changes);
        assert_eq!(finished.len(), 1);
        assert_eq!(finished[0].kind, Kind::Charge);
        // And a fresh one opened for the discharge.
        assert!(changes
            .iter()
            .any(|change| change.phase == Phase::Opened && change.session.kind == Kind::Discharge));
    }
}

#[cfg(test)]
mod trace_tests {
    use super::tests_support::*;
    use super::*;

    #[test]
    fn the_trace_is_thinned_to_a_point_a_minute() {
        // Polled every three seconds, as holding the link requires.
        let mut recorder = Recorder::new();
        let mut last = None;
        for step in 0..200u32 {
            let reading = fast_charging(1_000 + i64::from(step) * 3, step * 3);
            last = recorder.observe(&reading).pop();
        }
        let session = last.unwrap().session;
        assert_eq!(session.samples, 200, "every reading counted");
        // Just under ten minutes of charging is ten points, not two hundred.
        assert_eq!(session.trace.len(), 10);
        assert!(session
            .trace
            .windows(2)
            .all(|pair| pair[1].elapsed_s >= pair[0].elapsed_s + 60));
        assert_eq!(session.trace[0].elapsed_s, 0);
        assert!(session.trace[5].pack_mv.is_some());
        assert!(session.trace[5].current_ma.is_some());
    }
}

#[cfg(test)]
mod tests_support {
    use super::*;

    /// A charging reading for a charger being polled quickly.
    pub fn fast_charging(at: i64, elapsed: u32) -> Reading {
        Reading {
            at,
            channel: 1,
            state: RunState::Charging,
            chemistry: "LiHV".to_string(),
            set_cells: Some(6),
            cells: 6,
            pack_mv: Some(22_000 + elapsed),
            current_ma: Some(2_000),
            charge_mah: Some(elapsed / 2),
            elapsed_s: Some(elapsed),
            soc_percent: Some(u8::try_from(20 + elapsed / 60).unwrap_or(100).min(100)),
            temp_dc: Some(240),
            spread_mv: Some(12),
            resistance_tenths_mohm: vec![95; 6],
            target_ma: Some(2_000),
            target_mv: Some(25_200),
        }
    }
}
