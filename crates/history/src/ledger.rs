//! The record on disk, and the one place in this crate that touches a file.
//!
//! # Why append only
//!
//! The agent is a long running process holding a Bluetooth link, and it will
//! be killed in the middle of a charge: by a reboot, by a crash, by somebody
//! closing a laptop. A store that rewrites a whole file on every update has a
//! window in which that kill loses everything. Appending one line per change
//! has no such window. The worst a kill can do is leave a half written last
//! line, which is thrown away on the next read, costing one update rather
//! than the file.
//!
//! The cost is that a session appears several times: once when it starts,
//! once or twice while it runs, once when it ends. Reading folds them by
//! identifier and keeps the last, so the newest line wins and the older ones
//! are harmless. [`Ledger::compact`] removes them when it suits.
//!
//! # Why the files are JSON lines
//!
//! Because the thing being stored is a few thousand small records that a
//! person may one day want to read, grep or hand to something else. A real
//! database would be a better answer at a thousand times this volume and a
//! worse answer here, where it would mean a C dependency, a schema migration
//! story, and a file nobody can open.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use crate::eta::{self, Eta};
use crate::metrics::Rollup;
use crate::pack::{Pack, PackBook};
use crate::reading::{Kind, Reading};
use crate::scan::{self, Armed, Scanned};
use crate::session::{Change, Phase, Recorder, Session};

/// How often a run in progress is written down.
///
/// Only insurance against the process dying: the live answer is held in
/// memory and read from there. Two minutes costs almost nothing and bounds
/// what a crash can lose to the same.
const CHECKPOINT_EVERY_S: i64 = 120;

/// How recently a closed run must have ended to be worth taking back.
///
/// Twelve hours, measured against the newest ending on file rather than
/// against the clock, so that reading an old record does not resurrect
/// anything. Generous because the cost of offering a stale candidate is
/// nothing: a run is only taken back when the charger's own clock derives
/// exactly the same start time, which a different run will not.
const ADOPTABLE_FOR_S: i64 = 12 * 3_600;

/// What went wrong with the record.
#[derive(Debug)]
pub enum Error {
    /// A file could not be read.
    Read {
        /// Which file.
        path: PathBuf,
        /// Why.
        cause: std::io::Error,
    },
    /// A file could not be written.
    Write {
        /// Which file.
        path: PathBuf,
        /// Why.
        cause: std::io::Error,
    },
    /// A record could not be turned into JSON.
    Encode {
        /// Why.
        cause: serde_json::Error,
    },
    /// Something was asked about a pack that is not on file.
    NoSuchPack {
        /// Which one.
        id: String,
    },
    /// Something was asked about a session that is not on file.
    NoSuchSession {
        /// Which one.
        id: String,
    },
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Read { path, cause } => write!(f, "could not read {}: {cause}", path.display()),
            Error::Write { path, cause } => {
                write!(f, "could not write {}: {cause}", path.display())
            }
            Error::Encode { cause } => write!(f, "could not encode a record: {cause}"),
            Error::NoSuchPack { id } => write!(f, "no pack called {id}"),
            Error::NoSuchSession { id } => write!(f, "no session called {id}"),
        }
    }
}

impl std::error::Error for Error {}

/// What a compaction did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Compacted {
    /// Lines in the session file before.
    pub lines_before: usize,
    /// Lines after.
    pub lines_after: usize,
    /// Sessions whose minute by minute trace was dropped.
    pub traces_pruned: usize,
}

/// Every pack and every run, on disk and in memory.
#[derive(Debug)]
pub struct Ledger {
    root: PathBuf,
    book: PackBook,
    recorder: Recorder,
    sessions: BTreeMap<String, Session>,
    /// When each run in progress was last written down.
    checkpointed: BTreeMap<String, i64>,
    /// Scans waiting for a run to attach themselves to.
    armed: Vec<Armed>,
    /// Lines that could not be read, kept so somebody can be told.
    warnings: Vec<String>,
    /// How many lines the session file held when it was read.
    lines_read: usize,
}

impl Ledger {
    /// Open the record in a directory, creating it if it is not there.
    ///
    /// Runs left open by a previous process are handed back to the recorder
    /// rather than written off, so a restart in the middle of a charge
    /// continues the same session instead of starting a second one.
    pub fn open(root: impl AsRef<Path>) -> Result<Self, Error> {
        let root = root.as_ref().to_path_buf();
        std::fs::create_dir_all(&root).map_err(|cause| Error::Write {
            path: root.clone(),
            cause,
        })?;

        let mut warnings = Vec::new();
        let packs: Vec<Pack> = read_lines(&root.join("packs.jsonl"), &mut warnings)?;
        let (sessions, lines_read): (Vec<Session>, usize) =
            read_lines_counted(&root.join("sessions.jsonl"), &mut warnings)?;

        let mut book = PackBook::new();
        for pack in packs {
            book.put(pack);
        }
        let mut held: BTreeMap<String, Session> = BTreeMap::new();
        for mut session in sessions {
            // Runs recorded before the field existed carry their last current
            // only in the trace. Lift it out now, so that compacting away the
            // trace later cannot change whether a charge counts as finished.
            if session.end_current_ma.is_none() {
                session.end_current_ma = session.trace.last().and_then(|point| point.current_ma);
            }
            held.insert(session.id.clone(), session);
        }
        let open: Vec<Session> = held
            .values()
            .filter(|session| session.ended.is_none())
            .cloned()
            .collect();

        // Runs closed recently enough that the charger could still be in the
        // middle of them. The process can be restarted between a run being
        // written off during an outage and the charger coming back, so these
        // have to survive a restart or the recovery cannot happen.
        let newest = held
            .values()
            .filter_map(|session| session.ended)
            .max()
            .unwrap_or(0);
        let adoptable: Vec<Session> = held
            .values()
            .filter(|session| {
                session
                    .ended
                    .is_some_and(|ended| newest - ended <= ADOPTABLE_FOR_S)
            })
            .cloned()
            .collect();

        let armed: Vec<Armed> = read_lines(&root.join("armed.jsonl"), &mut warnings)?;

        Ok(Ledger {
            root,
            book,
            armed,
            recorder: Recorder::resuming_with(open, adoptable),
            sessions: held,
            checkpointed: BTreeMap::new(),
            warnings,
            lines_read,
        })
    }

    /// Lines that could not be read when the record was opened.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Take in one reading and write down whatever it changed.
    pub fn observe(&mut self, reading: &Reading) -> Result<Vec<Change>, Error> {
        let changes = self.recorder.observe(reading);
        self.settle(changes)
    }

    /// Close runs nothing has been heard from.
    pub fn tick(&mut self, now: i64) -> Result<Vec<Change>, Error> {
        let changes = self.recorder.tick(now);
        self.settle(changes)
    }

    /// Give each change a pack, remember it, and put it on disk where due.
    fn settle(&mut self, changes: Vec<Change>) -> Result<Vec<Change>, Error> {
        let mut settled = Vec::with_capacity(changes.len());
        for mut change in changes {
            // A scan taken before the pack went on, now claimed by the run
            // it was waiting for. This beats the guess below outright,
            // because it is the only identity here that was read rather
            // than inferred.
            if change.phase == Phase::Opened && change.session.pack.is_none() {
                let now = change.session.started;
                self.armed.retain(|held| held.is_live(now));
                if let Some(at) = self
                    .armed
                    .iter()
                    .position(|held| held.wants(change.session.channel))
                {
                    let held = self.armed.remove(at);
                    let (pack, _) =
                        self.book
                            .for_serial(&held.serial, &change.session.fingerprint, now);
                    self.write_pack(&pack)?;
                    self.rewrite_armed()?;
                    self.recorder.set_pack(change.session.channel, pack.clone());
                    change.session.pack = Some(pack);
                }
            }

            if change.session.pack.is_none() && change.session.fingerprint.is_real() {
                // Whatever is on the other channel right now cannot also be
                // on this one.
                let in_use: Vec<String> = self
                    .recorder
                    .in_progress()
                    .filter(|open| open.channel != change.session.channel)
                    .filter_map(|open| open.pack.clone())
                    .collect();
                if let Some((id, fresh)) =
                    self.book
                        .assign(&change.session.fingerprint, change.session.started, &in_use)
                {
                    change.session.pack = Some(id.clone());
                    // The recorder holds its own copy of a run in progress,
                    // and it is the one that will be closed later.
                    self.recorder.set_pack(change.session.channel, id.clone());
                    if fresh {
                        self.write_pack(&id)?;
                    }
                }
            }

            let due = match change.phase {
                Phase::Opened | Phase::Closed => true,
                Phase::Running => self
                    .checkpointed
                    .get(&change.session.id)
                    .is_none_or(|at| change.session.updated - at >= CHECKPOINT_EVERY_S),
            };
            if due {
                self.append("sessions.jsonl", &change.session)?;
                self.checkpointed
                    .insert(change.session.id.clone(), change.session.updated);
            }
            if change.phase == Phase::Closed {
                self.checkpointed.remove(&change.session.id);
                // The pack's last sighting moved, which is what decides where
                // the next unlabelled run of this shape goes.
                if let Some(id) = change.session.pack.clone() {
                    if let Some(pack) = self.book.get_mut(&id) {
                        pack.last_seen = pack.last_seen.max(change.session.updated);
                    }
                    self.write_pack(&id)?;
                }
            }

            self.sessions
                .insert(change.session.id.clone(), change.session.clone());
            settled.push(change);
        }
        Ok(settled)
    }

    /// Every run on file, newest first.
    pub fn sessions(&self) -> Vec<&Session> {
        let mut all: Vec<&Session> = self.sessions.values().collect();
        all.sort_by_key(|session| std::cmp::Reverse(session.started));
        all
    }

    /// One run by identifier.
    pub fn session(&self, id: &str) -> Option<&Session> {
        self.sessions.get(id)
    }

    /// Every run belonging to a pack.
    pub fn sessions_for(&self, pack: &str) -> Vec<&Session> {
        self.sessions()
            .into_iter()
            .filter(|session| session.pack.as_deref() == Some(pack))
            .collect()
    }

    /// The packs on file.
    pub fn packs(&self) -> &PackBook {
        &self.book
    }

    /// The run in progress on a channel.
    pub fn in_progress(&self, channel: u8) -> Option<&Session> {
        self.recorder.on_channel(channel)
    }

    /// Every pack and every number computed from its runs.
    pub fn rollup(&self) -> Rollup {
        let sessions: Vec<Session> = self.sessions.values().cloned().collect();
        Rollup::build(&self.book, &sessions)
    }

    /// How much longer the run on a channel has, if anything can be said.
    pub fn eta(&self, channel: u8, live: &Reading) -> Option<Eta> {
        let open = self.recorder.on_channel(channel)?;
        let pack = open.pack.clone();
        let past: Vec<Session> = match &pack {
            Some(id) => self
                .sessions
                .values()
                .filter(|session| session.pack.as_deref() == Some(id.as_str()))
                .cloned()
                .collect(),
            None => Vec::new(),
        };
        eta::estimate(open, live, &past, self.capacity_of(pack.as_deref()))
    }

    /// What a pack is believed to hold, in milliamp hours.
    fn capacity_of(&self, pack: Option<&str>) -> Option<u32> {
        let id = pack?;
        let known = self.book.get(id)?;
        if let Some(rated) = known.rated_mah {
            return Some(rated);
        }
        let measured: Vec<u32> = self
            .sessions
            .values()
            .filter(|session| session.pack.as_deref() == Some(id))
            .filter(|session| session.kind == Kind::Charge)
            .filter_map(|session| session.measured_capacity_mah())
            .collect();
        crate::metrics::median(&measured)
    }

    /// Rename a pack.
    pub fn rename(&mut self, id: &str, name: &str) -> Result<(), Error> {
        self.change_pack(id, |pack| pack.name = name.trim().to_string())
    }

    /// Record what the label on a pack says it holds.
    pub fn set_rated(&mut self, id: &str, mah: Option<u32>) -> Result<(), Error> {
        self.change_pack(id, |pack| pack.rated_mah = mah.filter(|mah| *mah > 0))
    }

    /// Take a pack out of service, or put it back.
    pub fn retire(&mut self, id: &str, retired: bool) -> Result<(), Error> {
        self.change_pack(id, |pack| pack.retired = retired)
    }

    /// Move a run to a different pack.
    ///
    /// The point of this is the case the automatic rule cannot get right: two
    /// identical packs charged alternately both look the same on the wire, so
    /// every run lands on whichever was used last and one pack collects
    /// everything. Correcting it afterwards is the only honest fix available.
    pub fn reassign(&mut self, session: &str, pack: &str) -> Result<(), Error> {
        if self.book.get(pack).is_none() {
            return Err(Error::NoSuchPack {
                id: pack.to_string(),
            });
        }
        let Some(held) = self.sessions.get_mut(session) else {
            return Err(Error::NoSuchSession {
                id: session.to_string(),
            });
        };
        held.pack = Some(pack.to_string());
        let copy = held.clone();
        self.append("sessions.jsonl", &copy)
    }

    /// Take a serial scanned off a pack and work out what it belongs to.
    ///
    /// `channel` is what the scanner said, where it said anything. Leaving
    /// it out asks this to work it out, which it can whenever exactly one
    /// run has recently started with nothing claiming it.
    ///
    /// Returns what happened rather than just succeeding, because the three
    /// outcomes want three different things from whoever is holding the
    /// phone: nothing, nothing, and a choice.
    pub fn scan(&mut self, serial: &str, channel: Option<u8>, now: i64) -> Result<Scanned, Error> {
        let serial = serial.trim();
        if serial.is_empty() {
            return Err(Error::NoSuchPack {
                id: "a scan needs a serial".to_string(),
            });
        }
        self.armed.retain(|held| held.is_live(now));

        // Runs that could be meant: channel, when it started, and whether a
        // scan has already settled what is on it.
        let open: Vec<(u8, i64, bool)> = self
            .recorder
            .in_progress()
            .map(|session| {
                let claimed = session
                    .pack
                    .as_deref()
                    .and_then(|id| self.book.get(id))
                    .is_some_and(|pack| pack.serial.is_some());
                (session.channel, session.started, claimed)
            })
            .collect();
        let candidates = scan::candidates(&open, now);

        // A channel asked for by name narrows it to that one.
        let wanted: Vec<u8> = match channel {
            Some(channel) => candidates
                .iter()
                .copied()
                .filter(|c| *c == channel)
                .collect(),
            None => candidates,
        };

        if wanted.len() > 1 {
            return Ok(Scanned::Ambiguous { channels: wanted });
        }

        let fingerprint = wanted
            .first()
            .and_then(|channel| self.recorder.on_channel(*channel))
            .map(|session| session.fingerprint.clone())
            .unwrap_or_default();
        let (pack, fresh) = self.book.for_serial(serial, &fingerprint, now);
        self.write_pack(&pack)?;

        match wanted.first() {
            Some(channel) => {
                let session = self.attach(*channel, &pack)?;
                Ok(Scanned::Attached {
                    pack,
                    channel: *channel,
                    session,
                    fresh,
                })
            }
            None => {
                // Nothing to attach to, so hold it for the next run. One
                // scan per channel at a time: scanning twice before putting
                // anything on means the second was the one meant.
                self.armed.retain(|held| held.channel != channel);
                let held = Armed {
                    serial: serial.to_string(),
                    channel,
                    at: now,
                };
                self.append("armed.jsonl", &held)?;
                self.armed.push(held);
                Ok(Scanned::Waiting {
                    pack,
                    channel,
                    fresh,
                })
            }
        }
    }

    /// Put a pack onto the run going on a channel, and write it down.
    fn attach(&mut self, channel: u8, pack: &str) -> Result<String, Error> {
        self.recorder.set_pack(channel, pack.to_string());
        let Some(session) = self.recorder.on_channel(channel).cloned() else {
            return Err(Error::NoSuchSession {
                id: format!("nothing running on channel {channel}"),
            });
        };
        self.append("sessions.jsonl", &session)?;
        self.sessions.insert(session.id.clone(), session.clone());
        Ok(session.id)
    }

    /// Scans still waiting for a run.
    pub fn waiting(&self) -> &[Armed] {
        &self.armed
    }

    /// Throw away scans that have not attached to anything yet.
    ///
    /// For the wrong label scanned, or a pack picked up and put back. They
    /// expire on their own, but ten minutes is a long time to wait knowing
    /// the next charge will be filed under the wrong battery.
    pub fn forget_waiting(&mut self) -> Result<usize, Error> {
        let had = self.armed.len();
        self.armed.clear();
        self.rewrite_armed()?;
        Ok(had)
    }

    /// Remove a run from the record for good.
    ///
    /// For the case where a run should never have been recorded at all,
    /// rather than merely landing on the wrong pack. The store is append
    /// only and a line cannot be unwritten, so this rewrites the file
    /// without it, which is what [`Ledger::compact`] already does.
    pub fn forget(&mut self, id: &str) -> Result<(), Error> {
        if self.sessions.remove(id).is_none() {
            return Err(Error::NoSuchSession { id: id.to_string() });
        }
        self.compact(None).map(|_| ())
    }

    /// Add a pack by hand, so an identical twin can be told apart.
    pub fn add_pack(
        &mut self,
        name: &str,
        fingerprint: crate::Fingerprint,
        at: i64,
    ) -> Result<String, Error> {
        if !fingerprint.is_real() {
            return Err(Error::NoSuchPack {
                id: "a pack needs a cell count".to_string(),
            });
        }
        // Always a new identifier, never a match. This exists precisely for
        // the twin that the matching rule cannot see.
        let id = self.book.free_id(&fingerprint);
        let mut pack = Pack::new(id.clone(), fingerprint, at);
        if !name.trim().is_empty() {
            pack.name = name.trim().to_string();
        }
        self.book.put(pack);
        self.write_pack(&id)?;
        Ok(id)
    }

    /// Change a pack and write it down.
    fn change_pack(&mut self, id: &str, change: impl FnOnce(&mut Pack)) -> Result<(), Error> {
        let Some(pack) = self.book.get_mut(id) else {
            return Err(Error::NoSuchPack { id: id.to_string() });
        };
        change(pack);
        self.write_pack(id)
    }

    /// Replace the waiting scans file with what is still waiting.
    fn rewrite_armed(&self) -> Result<(), Error> {
        let held: Vec<&Armed> = self.armed.iter().collect();
        self.rewrite("armed.jsonl", &held)
    }

    /// Append a pack's current state.
    fn write_pack(&mut self, id: &str) -> Result<(), Error> {
        let Some(pack) = self.book.get(id).cloned() else {
            return Err(Error::NoSuchPack { id: id.to_string() });
        };
        self.append("packs.jsonl", &pack)
    }

    /// Rewrite both files with one line per record.
    ///
    /// Optionally drops the minute by minute trace from runs older than a
    /// given age. The trace is what makes a past charge drawable and it is
    /// the bulk of the file; the totals and the curve survive, so the health
    /// figures and the time estimates are unaffected.
    pub fn compact(&mut self, drop_traces_before: Option<i64>) -> Result<Compacted, Error> {
        let mut traces_pruned = 0;
        if let Some(cutoff) = drop_traces_before {
            for session in self.sessions.values_mut() {
                if session.started < cutoff && !session.trace.is_empty() {
                    session.trace.clear();
                    traces_pruned += 1;
                }
            }
        }

        let mut sessions: Vec<&Session> = self.sessions.values().collect();
        sessions.sort_by_key(|session| session.started);
        let lines_after = sessions.len();
        self.rewrite("sessions.jsonl", &sessions)?;
        self.rewrite("packs.jsonl", &self.book.all().iter().collect::<Vec<_>>())?;

        let before = self.lines_read.max(lines_after);
        self.lines_read = lines_after;
        Ok(Compacted {
            lines_before: before,
            lines_after,
            traces_pruned,
        })
    }

    /// Add one line to a file.
    fn append(&self, name: &str, record: &impl serde::Serialize) -> Result<(), Error> {
        let path = self.root.join(name);
        let line = serde_json::to_string(record).map_err(|cause| Error::Encode { cause })?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|cause| Error::Write {
                path: path.clone(),
                cause,
            })?;
        writeln!(file, "{line}").map_err(|cause| Error::Write { path, cause })
    }

    /// Replace a file, through a temporary so a kill cannot truncate it.
    fn rewrite(&self, name: &str, records: &[&impl serde::Serialize]) -> Result<(), Error> {
        let path = self.root.join(name);
        let temporary = path.with_extension("jsonl.new");
        let mut body = String::new();
        for record in records {
            let line = serde_json::to_string(record).map_err(|cause| Error::Encode { cause })?;
            body.push_str(&line);
            body.push('\n');
        }
        std::fs::write(&temporary, body).map_err(|cause| Error::Write {
            path: temporary.clone(),
            cause,
        })?;
        std::fs::rename(&temporary, &path).map_err(|cause| Error::Write { path, cause })
    }
}

/// Read a file of JSON lines, skipping any that cannot be read.
///
/// A line that will not parse is almost always the last one, left half
/// written by a process that was killed mid append. Skipping it costs one
/// update. Refusing to start would cost the whole record, which is the worse
/// failure by a wide margin, so the line is noted and the rest is used.
fn read_lines<T: serde::de::DeserializeOwned>(
    path: &Path,
    warnings: &mut Vec<String>,
) -> Result<Vec<T>, Error> {
    Ok(read_lines_counted(path, warnings)?.0)
}

/// As [`read_lines`], and how many lines the file held.
fn read_lines_counted<T: serde::de::DeserializeOwned>(
    path: &Path,
    warnings: &mut Vec<String>,
) -> Result<(Vec<T>, usize), Error> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => return Ok((Vec::new(), 0)),
        Err(cause) => {
            return Err(Error::Read {
                path: path.to_path_buf(),
                cause,
            })
        }
    };

    let mut records = Vec::new();
    let mut lines = 0;
    for (number, line) in BufReader::new(file).lines().enumerate() {
        let line = line.map_err(|cause| Error::Read {
            path: path.to_path_buf(),
            cause,
        })?;
        if line.trim().is_empty() {
            continue;
        }
        lines += 1;
        match serde_json::from_str(&line) {
            Ok(record) => records.push(record),
            Err(cause) => warnings.push(format!(
                "{}: line {} could not be read and was skipped ({cause})",
                path.display(),
                number + 1
            )),
        }
    }
    Ok((records, lines))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reading::RunState;

    /// A directory of its own per test, cleaned up at the end.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("chargedeck-ledger-{}-{name}", std::process::id()));
            std::fs::remove_dir_all(&path).ok();
            Scratch(path)
        }

        fn open(&self) -> Ledger {
            Ledger::open(&self.0).expect("the record would not open")
        }

        fn read(&self, name: &str) -> String {
            std::fs::read_to_string(self.0.join(name)).unwrap_or_default()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    fn charging(at: i64, elapsed: u32, soc: u8, mah: u32) -> Reading {
        Reading {
            at,
            channel: 1,
            state: RunState::Charging,
            chemistry: "LiHV".to_string(),
            set_cells: Some(6),
            cells: 6,
            pack_mv: Some(22_000 + u32::from(soc) * 32),
            current_ma: Some(2_000),
            charge_mah: Some(mah),
            elapsed_s: Some(elapsed),
            soc_percent: Some(soc),
            temp_dc: Some(250),
            spread_mv: Some(12),
            resistance_tenths_mohm: vec![95, 98, 91, 99, 94, 96],
            target_ma: Some(2_000),
            target_mv: Some(25_200),
        }
    }

    /// A whole charge from twenty per cent to full, a reading a minute.
    fn charge_into(ledger: &mut Ledger, start: i64) {
        for step in 0..=40u32 {
            let soc = (20 + u8::try_from(step * 2).unwrap()).min(100);
            ledger
                .observe(&charging(
                    start + i64::from(step) * 60,
                    step * 60,
                    soc,
                    step * 25,
                ))
                .unwrap();
        }
        let mut done = charging(start + 2_460, 2_460, 100, 1_000);
        done.state = RunState::Done;
        ledger.observe(&done).unwrap();
    }

    #[test]
    fn a_charge_is_written_down_and_comes_back_after_a_restart() {
        let scratch = Scratch::new("restart");
        {
            let mut ledger = scratch.open();
            charge_into(&mut ledger, 1_000);
        }

        // A new process, reading only what is on disk.
        let ledger = scratch.open();
        assert!(ledger.warnings().is_empty());
        let sessions = ledger.sessions();
        assert_eq!(sessions.len(), 1);
        assert!(sessions[0].complete);
        assert_eq!(sessions[0].charge_mah, Some(1_000));
        assert_eq!(sessions[0].pack.as_deref(), Some("lihv-6s"));
        assert_eq!(ledger.packs().all().len(), 1);
        assert_eq!(ledger.packs().get("lihv-6s").unwrap().name, "6S LiHV");
    }

    #[test]
    fn a_run_interrupted_by_the_process_dying_continues_as_one_session() {
        let scratch = Scratch::new("crash");
        let id = {
            let mut ledger = scratch.open();
            for step in 0..15u32 {
                ledger
                    .observe(&charging(
                        1_000 + i64::from(step) * 60,
                        step * 60,
                        20 + u8::try_from(step * 2).unwrap(),
                        step * 25,
                    ))
                    .unwrap();
            }
            ledger.in_progress(1).unwrap().id.clone()
        };

        // Killed here. Whatever was checkpointed is all there is.
        let mut ledger = scratch.open();
        assert_eq!(
            ledger.in_progress(1).map(|s| s.id.clone()),
            Some(id.clone())
        );

        for step in 15..=40u32 {
            let soc = (20 + u8::try_from(step * 2).unwrap()).min(100);
            ledger
                .observe(&charging(
                    1_000 + i64::from(step) * 60,
                    step * 60,
                    soc,
                    step * 25,
                ))
                .unwrap();
        }
        let mut done = charging(1_000 + 2_460, 2_460, 100, 1_000);
        done.state = RunState::Done;
        ledger.observe(&done).unwrap();

        let sessions = ledger.sessions();
        assert_eq!(sessions.len(), 1, "one charge, not two");
        assert_eq!(sessions[0].id, id);
        assert!(sessions[0].complete);
        assert_eq!(sessions[0].start_soc, Some(20));
    }

    #[test]
    fn a_half_written_last_line_costs_one_update_rather_than_the_record() {
        let scratch = Scratch::new("torn");
        {
            let mut ledger = scratch.open();
            charge_into(&mut ledger, 1_000);
        }
        // What a process killed mid append leaves behind.
        let path = scratch.0.join("sessions.jsonl");
        let mut body = std::fs::read_to_string(&path).unwrap();
        body.push_str("{\"id\":\"c1-999\",\"pack\":nul");
        std::fs::write(&path, body).unwrap();

        let ledger = scratch.open();
        assert_eq!(ledger.warnings().len(), 1);
        assert!(ledger.warnings()[0].contains("skipped"));
        assert_eq!(ledger.sessions().len(), 1, "the good records survived");
        assert!(ledger.sessions()[0].complete);
    }

    #[test]
    fn a_run_in_progress_is_checkpointed_but_not_on_every_reading() {
        let scratch = Scratch::new("checkpoint");
        let mut ledger = scratch.open();
        // Twenty minutes of charging, polled every three seconds as holding
        // the link requires.
        for step in 0..400u32 {
            ledger
                .observe(&charging(
                    1_000 + i64::from(step) * 3,
                    step * 3,
                    20 + u8::try_from(step / 20).unwrap(),
                    step,
                ))
                .unwrap();
        }
        let lines = scratch.read("sessions.jsonl").lines().count();
        // One for the opening, then one every two minutes. Nowhere near 400.
        assert!(
            (2..=12).contains(&lines),
            "{lines} lines is not a checkpoint"
        );
    }

    #[test]
    fn compacting_leaves_one_line_per_record() {
        let scratch = Scratch::new("compact");
        let mut ledger = scratch.open();
        charge_into(&mut ledger, 1_000);
        charge_into(&mut ledger, 100_000);

        let before = scratch.read("sessions.jsonl").lines().count();
        assert!(
            before > 2,
            "{before} lines, so there is something to compact"
        );

        let done = ledger.compact(None).unwrap();
        assert_eq!(done.lines_after, 2);
        assert_eq!(scratch.read("sessions.jsonl").lines().count(), 2);
        assert_eq!(scratch.read("packs.jsonl").lines().count(), 1);

        // And it still reads back the same.
        let reopened = scratch.open();
        assert_eq!(reopened.sessions().len(), 2);
        assert!(reopened.sessions().iter().all(|session| session.complete));
    }

    #[test]
    fn compacting_can_drop_old_traces_without_losing_the_figures() {
        let scratch = Scratch::new("prune");
        let mut ledger = scratch.open();
        charge_into(&mut ledger, 1_000);
        charge_into(&mut ledger, 10_000_000);

        let before = ledger.rollup();
        let done = ledger.compact(Some(5_000_000)).unwrap();
        assert_eq!(done.traces_pruned, 1);

        let after = scratch.open();
        let sessions = after.sessions();
        // Newest first, so the recent one keeps its trace and the old one
        // does not.
        assert!(!sessions[0].trace.is_empty());
        assert!(sessions[1].trace.is_empty());
        // The curve and the totals are untouched, so nothing downstream moved.
        assert!(!sessions[1].curve.is_empty());
        assert_eq!(
            after.rollup().packs[0].capacity_mah,
            before.packs[0].capacity_mah
        );
        assert_eq!(after.rollup().packs[0].charges, 2);
    }

    #[test]
    fn the_estimate_improves_once_the_pack_has_a_history() {
        let scratch = Scratch::new("eta");
        let mut ledger = scratch.open();

        // Partway into the first charge there is nothing to go on but the
        // climb rate.
        for step in 0..=15u32 {
            ledger
                .observe(&charging(
                    1_000 + i64::from(step) * 60,
                    step * 60,
                    20 + u8::try_from(step * 2).unwrap(),
                    step * 25,
                ))
                .unwrap();
        }
        let live = charging(1_900, 900, 50, 375);
        let first = ledger.eta(1, &live).unwrap();
        assert!(!first.basis.is_measured());

        // Finish it, then start another from the same place.
        for step in 16..=40u32 {
            let soc = (20 + u8::try_from(step * 2).unwrap()).min(100);
            ledger
                .observe(&charging(
                    1_000 + i64::from(step) * 60,
                    step * 60,
                    soc,
                    step * 25,
                ))
                .unwrap();
        }
        let mut done = charging(1_000 + 2_460, 2_460, 100, 1_000);
        done.state = RunState::Done;
        ledger.observe(&done).unwrap();

        for step in 0..=15u32 {
            ledger
                .observe(&charging(
                    500_000 + i64::from(step) * 60,
                    step * 60,
                    20 + u8::try_from(step * 2).unwrap(),
                    step * 25,
                ))
                .unwrap();
        }
        let second = ledger.eta(1, &charging(500_900, 900, 50, 375)).unwrap();
        assert_eq!(second.basis, crate::eta::Basis::History { charges: 1 });
        // The first charge took 2460 seconds and was at fifty per cent after
        // 900, so about twenty six minutes should be left.
        assert!(
            (1_400..1_700).contains(&second.seconds),
            "{} seconds",
            second.seconds
        );
    }

    #[test]
    fn a_pack_can_be_named_rated_and_kept_across_restarts() {
        let scratch = Scratch::new("naming");
        {
            let mut ledger = scratch.open();
            charge_into(&mut ledger, 1_000);
            ledger.rename("lihv-6s", "Tattu 1050").unwrap();
            ledger.set_rated("lihv-6s", Some(1_050)).unwrap();
        }

        let ledger = scratch.open();
        let pack = ledger.packs().get("lihv-6s").unwrap();
        assert_eq!(pack.name, "Tattu 1050");
        assert_eq!(pack.rated_mah, Some(1_050));
        // And the rating is now the yardstick for health.
        let health = &ledger.rollup().packs[0];
        assert!(health.health_against_rating);
        assert_eq!(health.name, "Tattu 1050");
    }

    #[test]
    fn a_twin_pack_can_be_added_and_a_run_moved_to_it() {
        let scratch = Scratch::new("twin");
        let mut ledger = scratch.open();
        charge_into(&mut ledger, 1_000);
        charge_into(&mut ledger, 100_000);

        // Both landed on the one pack, which is what the rule does with two
        // identical batteries.
        assert_eq!(ledger.rollup().packs[0].charges, 2);

        let twin = ledger
            .add_pack(
                "Tattu number two",
                crate::Fingerprint::new("LiHV", 6),
                100_000,
            )
            .unwrap();
        assert_eq!(twin, "lihv-6s-2");

        let second = ledger.sessions()[0].id.clone();
        ledger.reassign(&second, &twin).unwrap();

        let rollup = ledger.rollup();
        assert_eq!(rollup.packs.len(), 2);
        assert_eq!(rollup.pack("lihv-6s").unwrap().charges, 1);
        assert_eq!(rollup.pack("lihv-6s-2").unwrap().charges, 1);
        assert_eq!(rollup.pack("lihv-6s-2").unwrap().name, "Tattu number two");

        // And it survives a restart.
        drop(ledger);
        assert_eq!(scratch.open().rollup().packs.len(), 2);
    }

    #[test]
    fn two_identical_packs_charging_at_once_are_told_apart() {
        // The case that exposed this: two 6S LiHV packs, one on each channel,
        // charging together. They are identical on the wire, so nothing but
        // the fact that both are on the charger says they are two batteries.
        let scratch = Scratch::new("both-channels");
        let mut ledger = scratch.open();

        for step in 0..10u32 {
            let at = 1_000 + i64::from(step) * 60;
            let soc = 20 + u8::try_from(step * 2).unwrap();
            ledger
                .observe(&charging(at, step * 60, soc, step * 25))
                .unwrap();

            let mut other = charging(at, step * 60, 90 + u8::try_from(step).unwrap(), step * 10);
            other.channel = 2;
            ledger.observe(&other).unwrap();
        }

        let first = ledger.in_progress(1).unwrap().pack.clone();
        let second = ledger.in_progress(2).unwrap().pack.clone();
        assert!(first.is_some() && second.is_some());
        assert_ne!(first, second, "one battery cannot be in both sockets");
        assert_eq!(ledger.packs().all().len(), 2);
    }

    #[test]
    fn a_pack_carried_from_one_socket_to_the_other_stays_one_pack() {
        let scratch = Scratch::new("carried");
        let mut ledger = scratch.open();
        charge_into(&mut ledger, 1_000);

        // Same shape, later, on the other channel, with nothing else running.
        for step in 0..5u32 {
            let mut later = charging(
                500_000 + i64::from(step) * 60,
                step * 60,
                30 + u8::try_from(step).unwrap(),
                step * 25,
            );
            later.channel = 2;
            ledger.observe(&later).unwrap();
        }

        assert_eq!(
            ledger.packs().all().len(),
            1,
            "no reason to invent a second"
        );
        assert_eq!(
            ledger.in_progress(2).unwrap().pack.as_deref(),
            Some("lihv-6s")
        );
    }

    #[test]
    fn a_run_can_be_removed_for_good() {
        let scratch = Scratch::new("forget");
        let mut ledger = scratch.open();
        charge_into(&mut ledger, 1_000);
        charge_into(&mut ledger, 100_000);
        assert_eq!(ledger.sessions().len(), 2);

        let doomed = ledger.sessions()[0].id.clone();
        ledger.forget(&doomed).unwrap();
        assert_eq!(ledger.sessions().len(), 1);
        assert!(ledger.session(&doomed).is_none());

        // And it is gone from the file, not merely from memory.
        let reopened = scratch.open();
        assert_eq!(reopened.sessions().len(), 1);
        assert!(reopened.session(&doomed).is_none());
        assert_eq!(reopened.rollup().packs[0].charges, 1);

        assert!(matches!(
            ledger.forget("never-existed"),
            Err(Error::NoSuchSession { .. })
        ));
    }

    #[test]
    fn a_scan_lands_on_the_run_that_just_started() {
        // The common case: put the pack on, scan it, done.
        let scratch = Scratch::new("scan-obvious");
        let mut ledger = scratch.open();
        ledger.observe(&charging(1_000, 0, 20, 0)).unwrap();

        let what = ledger.scan("PK-0007", None, 1_030).unwrap();
        let Scanned::Attached {
            pack,
            channel,
            fresh,
            ..
        } = what
        else {
            panic!("expected it to attach, got {what:?}");
        };
        assert_eq!(channel, 1);
        assert!(fresh, "a serial never seen before");
        assert_eq!(
            ledger.packs().get(&pack).unwrap().serial.as_deref(),
            Some("PK-0007")
        );
        assert_eq!(
            ledger.in_progress(1).unwrap().pack.as_deref(),
            Some(&pack[..])
        );
    }

    #[test]
    fn the_same_serial_comes_back_to_the_same_pack() {
        let scratch = Scratch::new("scan-same");
        let mut ledger = scratch.open();
        ledger.observe(&charging(1_000, 0, 20, 0)).unwrap();
        let first = match ledger.scan("PK-0007", None, 1_030).unwrap() {
            Scanned::Attached { pack, .. } => pack,
            other => panic!("{other:?}"),
        };
        charge_into(&mut ledger, 50_000);

        ledger.observe(&charging(500_000, 0, 20, 0)).unwrap();
        let again = match ledger.scan("PK-0007", None, 500_030).unwrap() {
            Scanned::Attached { pack, fresh, .. } => {
                assert!(!fresh, "this serial is on file");
                pack
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(first, again);
    }

    #[test]
    fn two_packs_going_on_together_asks_rather_than_guessing() {
        let scratch = Scratch::new("scan-ambiguous");
        let mut ledger = scratch.open();
        ledger.observe(&charging(1_000, 0, 20, 0)).unwrap();
        let mut other = charging(1_004, 0, 90, 0);
        other.channel = 2;
        ledger.observe(&other).unwrap();

        match ledger.scan("PK-0007", None, 1_030).unwrap() {
            Scanned::Ambiguous { channels } => assert_eq!(channels, vec![1, 2]),
            other => panic!("a coin toss is not an answer: {other:?}"),
        }

        // Naming the channel settles it.
        match ledger.scan("PK-0007", Some(2), 1_040).unwrap() {
            Scanned::Attached { channel, .. } => assert_eq!(channel, 2),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn scanning_the_second_pack_does_not_take_the_first_ones_identity() {
        let scratch = Scratch::new("scan-pair");
        let mut ledger = scratch.open();
        ledger.observe(&charging(1_000, 0, 20, 0)).unwrap();
        let mut other = charging(1_004, 0, 90, 0);
        other.channel = 2;
        ledger.observe(&other).unwrap();

        ledger.scan("PK-0001", Some(1), 1_030).unwrap();
        // Now only channel two is unclaimed, so the next scan is obvious.
        match ledger.scan("PK-0002", None, 1_040).unwrap() {
            Scanned::Attached { channel, .. } => assert_eq!(channel, 2),
            other => panic!("{other:?}"),
        }

        let first = ledger.in_progress(1).unwrap().pack.clone().unwrap();
        let second = ledger.in_progress(2).unwrap().pack.clone().unwrap();
        assert_ne!(first, second);
        assert_eq!(
            ledger.packs().get(&first).unwrap().serial.as_deref(),
            Some("PK-0001")
        );
        assert_eq!(
            ledger.packs().get(&second).unwrap().serial.as_deref(),
            Some("PK-0002")
        );
    }

    #[test]
    fn a_scan_at_the_shelf_waits_for_the_pack_to_go_on() {
        let scratch = Scratch::new("scan-armed");
        let mut ledger = scratch.open();

        match ledger.scan("PK-0007", None, 1_000).unwrap() {
            Scanned::Waiting { channel, .. } => assert_eq!(channel, None),
            other => panic!("{other:?}"),
        }
        assert_eq!(ledger.waiting().len(), 1);

        ledger.observe(&charging(1_060, 0, 20, 0)).unwrap();
        let pack = ledger.in_progress(1).unwrap().pack.clone().unwrap();
        assert_eq!(
            ledger.packs().get(&pack).unwrap().serial.as_deref(),
            Some("PK-0007"),
            "the waiting scan claimed the run"
        );
        assert!(ledger.waiting().is_empty(), "and stopped waiting");
    }

    #[test]
    fn a_forgotten_scan_expires_rather_than_claiming_something_hours_later() {
        let scratch = Scratch::new("scan-stale");
        let mut ledger = scratch.open();
        ledger.scan("PK-0007", None, 1_000).unwrap();

        // Hours pass, then an unrelated pack goes on.
        ledger.observe(&charging(1_000 + 20_000, 0, 20, 0)).unwrap();
        let pack = ledger.in_progress(1).unwrap().pack.clone().unwrap();
        assert_eq!(
            ledger.packs().get(&pack).unwrap().serial,
            None,
            "a stale scan must not name it"
        );
    }

    #[test]
    fn a_scanned_pack_is_never_guessed_onto_another_run() {
        // The guess works by elimination over packs of the same shape. One
        // that carries a serial is out of that pool entirely, or an
        // inference would quietly overwrite a fact.
        let scratch = Scratch::new("scan-exclusive");
        let mut ledger = scratch.open();
        ledger.observe(&charging(1_000, 0, 20, 0)).unwrap();
        let named = match ledger.scan("PK-0007", None, 1_030).unwrap() {
            Scanned::Attached { pack, .. } => pack,
            other => panic!("{other:?}"),
        };
        for step in 1..6u32 {
            let mut stopped = charging(1_000 + i64::from(step) * 60, 0, 20, 0);
            stopped.state = RunState::Idle;
            ledger.observe(&stopped).unwrap();
        }

        // A later run of exactly the same shape, with no scan.
        ledger.observe(&charging(900_000, 0, 20, 0)).unwrap();
        let guessed = ledger.in_progress(1).unwrap().pack.clone().unwrap();
        assert_ne!(guessed, named);
        assert_eq!(ledger.packs().get(&guessed).unwrap().serial, None);
    }

    #[test]
    fn a_scan_survives_the_process_restarting() {
        let scratch = Scratch::new("scan-restart");
        {
            let mut ledger = scratch.open();
            ledger.scan("PK-0007", None, 1_000).unwrap();
        }

        let mut ledger = scratch.open();
        assert_eq!(ledger.waiting().len(), 1);
        ledger.observe(&charging(1_060, 0, 20, 0)).unwrap();
        let pack = ledger.in_progress(1).unwrap().pack.clone().unwrap();
        assert_eq!(
            ledger.packs().get(&pack).unwrap().serial.as_deref(),
            Some("PK-0007")
        );
    }

    #[test]
    fn a_scan_with_nothing_on_it_is_refused() {
        let scratch = Scratch::new("scan-empty");
        let mut ledger = scratch.open();
        assert!(ledger.scan("   ", None, 1_000).is_err());
    }

    #[test]
    fn asking_about_something_that_is_not_there_says_so() {
        let scratch = Scratch::new("missing");
        let mut ledger = scratch.open();
        assert!(matches!(
            ledger.rename("nothing", "x"),
            Err(Error::NoSuchPack { .. })
        ));
        assert!(matches!(
            ledger.reassign("nothing", "nowhere"),
            Err(Error::NoSuchPack { .. })
        ));
        charge_into(&mut ledger, 1_000);
        assert!(matches!(
            ledger.reassign("nothing", "lihv-6s"),
            Err(Error::NoSuchSession { .. })
        ));
        assert!(ledger.session("nothing").is_none());
    }

    #[test]
    fn an_empty_record_answers_everything_without_complaining() {
        let scratch = Scratch::new("empty");
        let ledger = scratch.open();
        assert!(ledger.sessions().is_empty());
        assert!(ledger.packs().all().is_empty());
        assert!(ledger.in_progress(1).is_none());
        assert_eq!(ledger.eta(1, &charging(1_000, 0, 50, 0)), None);
        let rollup = ledger.rollup();
        assert_eq!(rollup.sessions, 0);
        assert!(rollup.packs.is_empty());
    }
}
