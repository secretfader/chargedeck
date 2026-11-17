//! Which pack this is.
//!
//! The charger does not know. There is no serial number on the wire and no
//! field that distinguishes one 6S pack from the next, so a cycle count is
//! only ever as good as the guess about which battery is on the clamps. This
//! module makes that guess explicitly rather than pretending it is a
//! measurement.
//!
//! # The rule
//!
//! Chemistry and cell count come off the wire, and together they are a
//! [`Fingerprint`]. A run whose fingerprint matches exactly one known pack
//! belongs to that pack. A fingerprint matching several goes to whichever was
//! on the charger most recently, because the common case by far is the same
//! pack going back on. A fingerprint matching none creates a pack.
//!
//! Charge current is deliberately not part of the fingerprint. The same pack
//! charged at 2 A one day and 4 A the next is still the same pack, and
//! folding the rate into its identity would double the count and halve every
//! average. The rate is recorded on the session instead, where it belongs.
//!
//! # Where the guess is wrong
//!
//! Two identical packs charged alternately both land on whichever was used
//! last, so one accumulates every cycle and the other none. That is why a
//! pack can be renamed and a session reassigned: the automatic answer is a
//! default that keeps the record useful with no effort, not a claim that the
//! charger can tell batteries apart.

use serde::{Deserialize, Serialize};

/// What the charger can tell about a pack without being told.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct Fingerprint {
    /// The chemistry the channel is set to, as the decoder spells it.
    pub chemistry: String,
    /// How many cells the pack has.
    pub cells: u8,
}

impl Fingerprint {
    /// A stand in built from a serial, for a pack met before the charger
    /// has said anything about it.
    pub fn from_serial(serial: &str) -> Self {
        Fingerprint {
            chemistry: serial.to_string(),
            cells: 0,
        }
    }

    /// A fingerprint from the two fields that make one.
    pub fn new(chemistry: &str, cells: u8) -> Self {
        Fingerprint {
            chemistry: chemistry.to_string(),
            cells,
        }
    }

    /// A short slug, used to build readable pack identifiers.
    pub fn slug(&self) -> String {
        let chemistry: String = self
            .chemistry
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .flat_map(|c| c.to_lowercase())
            .collect();
        let chemistry = if chemistry.is_empty() {
            "pack".to_string()
        } else {
            chemistry
        };
        if self.cells == 0 {
            return chemistry;
        }
        format!("{}-{}s", chemistry, self.cells)
    }

    /// What to call a pack nobody has named, as in `6S LiHV`.
    pub fn default_name(&self) -> String {
        if self.chemistry.is_empty() || self.chemistry == "unknown" {
            format!("{}S pack", self.cells)
        } else {
            format!("{}S {}", self.cells, self.chemistry)
        }
    }

    /// Whether this fingerprint describes a pack at all.
    ///
    /// A channel with nothing on it reports no cells, and a run recorded
    /// against a nought cell pack would be a record of the empty socket.
    pub fn is_real(&self) -> bool {
        self.cells > 0
    }
}

/// One battery, as far as the record is concerned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pack {
    /// A stable identifier, readable on purpose so the files can be read.
    pub id: String,
    /// What the owner calls it.
    pub name: String,
    /// What the charger sees.
    pub fingerprint: Fingerprint,
    /// The serial from the label on the pack, where one has been scanned.
    ///
    /// The only identity here that is a fact rather than a guess. Everything
    /// else in this module works out which battery is on the charger by
    /// elimination, because the charger reports nothing that separates two
    /// packs of the same shape. A serial read off the pack itself answers
    /// the question outright, and a pack that has one stops relying on the
    /// guesswork entirely.
    #[serde(default)]
    pub serial: Option<String>,
    /// The capacity printed on the label, in milliamp hours, if it was given.
    ///
    /// Optional because the charger cannot measure it and the owner may not
    /// have said. Where it is absent the measured capacity stands on its own;
    /// where it is present the two together give the number that matters,
    /// which is how much of the original capacity is left.
    pub rated_mah: Option<u32>,
    /// When this pack was first seen, in seconds since the epoch.
    pub first_seen: i64,
    /// When it was last seen.
    pub last_seen: i64,
    /// Whether it has been taken out of service.
    ///
    /// Retired packs keep their history and stop collecting new sessions, so
    /// a pack that has been thrown away does not silently absorb the runs of
    /// its replacement.
    #[serde(default)]
    pub retired: bool,
}

impl Pack {
    /// A new pack with the default name for its fingerprint.
    pub fn new(id: String, fingerprint: Fingerprint, at: i64) -> Self {
        Pack {
            name: fingerprint.default_name(),
            id,
            fingerprint,
            serial: None,
            rated_mah: None,
            first_seen: at,
            last_seen: at,
            retired: false,
        }
    }
}

/// Every known pack, and the rule for deciding which one is on the charger.
#[derive(Debug, Clone, Default)]
pub struct PackBook {
    packs: Vec<Pack>,
}

impl PackBook {
    /// An empty book.
    pub fn new() -> Self {
        PackBook::default()
    }

    /// A book holding packs already on file.
    pub fn from_packs(packs: Vec<Pack>) -> Self {
        PackBook { packs }
    }

    /// Every pack, oldest first.
    pub fn all(&self) -> &[Pack] {
        &self.packs
    }

    /// One pack by identifier.
    pub fn get(&self, id: &str) -> Option<&Pack> {
        self.packs.iter().find(|pack| pack.id == id)
    }

    /// One pack by the serial scanned off its label.
    pub fn by_serial(&self, serial: &str) -> Option<&Pack> {
        self.packs
            .iter()
            .find(|pack| pack.serial.as_deref() == Some(serial))
    }

    /// The pack carrying a serial, inventing one if it is new.
    ///
    /// Returns the identifier and whether it had to be invented. A serial is
    /// taken at face value: if the label says this is a different battery
    /// then it is, whatever the chemistry and cell count happen to match.
    pub fn for_serial(
        &mut self,
        serial: &str,
        fingerprint: &Fingerprint,
        at: i64,
    ) -> (String, bool) {
        if let Some(pack) = self.by_serial(serial) {
            let id = pack.id.clone();
            if let Some(pack) = self.get_mut(&id) {
                pack.last_seen = pack.last_seen.max(at);
                // A pack first met at the shelf has no shape yet. Fill it in
                // the moment the charger says what it is, and give it a
                // proper name if it is still going by its serial.
                if !pack.fingerprint.is_real() && fingerprint.is_real() {
                    if pack.name == serial {
                        pack.name = fingerprint.default_name();
                    }
                    pack.fingerprint = fingerprint.clone();
                }
            }
            return (id, false);
        }

        let id = if fingerprint.is_real() {
            self.free_id(fingerprint)
        } else {
            self.free_id(&Fingerprint::from_serial(serial))
        };
        let mut pack = Pack::new(id.clone(), fingerprint.clone(), at);
        // Scanned off a shelf, so nothing yet says how many cells it has or
        // what chemistry it is. The serial is all there is to call it, and
        // it beats "0S pack" by a distance.
        if !fingerprint.is_real() {
            pack.name = serial.to_string();
        }
        pack.serial = Some(serial.to_string());
        self.put(pack);
        (id, true)
    }

    /// One pack by identifier, to change.
    pub fn get_mut(&mut self, id: &str) -> Option<&mut Pack> {
        self.packs.iter_mut().find(|pack| pack.id == id)
    }

    /// Add or replace a pack, keeping the book sorted by first sighting.
    pub fn put(&mut self, pack: Pack) {
        match self.packs.iter_mut().find(|held| held.id == pack.id) {
            Some(held) => *held = pack,
            None => {
                self.packs.push(pack);
                self.packs
                    .sort_by_key(|pack| (pack.first_seen, pack.id.clone()));
            }
        }
    }

    /// Which pack a run with this fingerprint belongs to, creating one if
    /// nothing matches.
    ///
    /// Returns the identifier, and whether a pack had to be invented. The
    /// caller wants to know, because a new pack is worth writing to the file
    /// and worth mentioning, where a match is routine.
    ///
    /// `in_use` names packs that are on the charger right now, on some other
    /// channel. They are excluded, because one battery cannot be in two
    /// sockets at once. That single rule does most of the work of telling
    /// identical packs apart: charge two 6S packs side by side and the second
    /// channel is forced to conclude it is holding a different battery, which
    /// it is. Without it both channels land on one pack and its cycle count
    /// counts two batteries' worth of wear.
    pub fn assign(
        &mut self,
        fingerprint: &Fingerprint,
        at: i64,
        in_use: &[String],
    ) -> Option<(String, bool)> {
        if !fingerprint.is_real() {
            return None;
        }

        let best = self
            .packs
            .iter()
            .filter(|pack| !pack.retired && &pack.fingerprint == fingerprint)
            // A pack that carries a serial is only ever chosen by that
            // serial. Guessing one onto a run would overwrite a fact with an
            // inference, and the whole point of scanning is not to do that.
            .filter(|pack| pack.serial.is_none())
            .filter(|pack| !in_use.iter().any(|busy| busy == &pack.id))
            .max_by_key(|pack| pack.last_seen)
            .map(|pack| pack.id.clone());

        if let Some(id) = best {
            if let Some(pack) = self.get_mut(&id) {
                pack.last_seen = pack.last_seen.max(at);
            }
            return Some((id, false));
        }

        let id = self.free_id(fingerprint);
        let pack = Pack::new(id.clone(), fingerprint.clone(), at);
        self.put(pack);
        Some((id, true))
    }

    /// The next unused identifier for a fingerprint.
    ///
    /// The first 6S LiHV pack is `lihv-6s`; a second one, added because the
    /// owner split the history, is `lihv-6s-2`. Readable because these end up
    /// in a file somebody may have to look at.
    pub fn free_id(&self, fingerprint: &Fingerprint) -> String {
        let base = fingerprint.slug();
        if self.get(&base).is_none() {
            return base;
        }
        (2..)
            .map(|n| format!("{base}-{n}"))
            .find(|id| self.get(id).is_none())
            .unwrap_or(base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lihv6() -> Fingerprint {
        Fingerprint::new("LiHV", 6)
    }

    #[test]
    fn a_fingerprint_names_itself_the_way_a_person_would() {
        assert_eq!(lihv6().slug(), "lihv-6s");
        assert_eq!(lihv6().default_name(), "6S LiHV");
        assert_eq!(Fingerprint::new("unknown", 4).default_name(), "4S pack");
    }

    #[test]
    fn the_first_run_of_a_shape_invents_a_pack() {
        let mut book = PackBook::new();
        let (id, fresh) = book.assign(&lihv6(), 1_000, &[]).unwrap();
        assert_eq!(id, "lihv-6s");
        assert!(fresh);
        assert_eq!(book.get(&id).unwrap().name, "6S LiHV");
    }

    #[test]
    fn the_second_run_of_a_shape_finds_the_same_pack() {
        let mut book = PackBook::new();
        let (first, _) = book.assign(&lihv6(), 1_000, &[]).unwrap();
        let (second, fresh) = book.assign(&lihv6(), 2_000, &[]).unwrap();
        assert_eq!(first, second);
        assert!(!fresh);
        assert_eq!(book.all().len(), 1);
        assert_eq!(book.get(&second).unwrap().last_seen, 2_000);
    }

    #[test]
    fn two_packs_of_one_shape_go_to_whichever_was_used_last() {
        let mut book = PackBook::new();
        book.put(Pack {
            last_seen: 5_000,
            ..Pack::new("lihv-6s".into(), lihv6(), 1_000)
        });
        book.put(Pack {
            last_seen: 9_000,
            ..Pack::new("lihv-6s-2".into(), lihv6(), 2_000)
        });
        let (id, fresh) = book.assign(&lihv6(), 10_000, &[]).unwrap();
        assert_eq!(id, "lihv-6s-2");
        assert!(!fresh);
    }

    #[test]
    fn a_retired_pack_does_not_absorb_the_runs_of_its_replacement() {
        let mut book = PackBook::new();
        book.put(Pack {
            retired: true,
            last_seen: 9_000,
            ..Pack::new("lihv-6s".into(), lihv6(), 1_000)
        });
        let (id, fresh) = book.assign(&lihv6(), 10_000, &[]).unwrap();
        assert_eq!(id, "lihv-6s-2");
        assert!(fresh);
    }

    #[test]
    fn two_packs_charging_at_once_cannot_be_the_same_battery() {
        // Channel A took the known pack. Channel B has an identical one on
        // it, and the only thing that proves they are different batteries is
        // that both are on the charger at the same moment.
        let mut book = PackBook::new();
        let (first, _) = book.assign(&lihv6(), 1_000, &[]).unwrap();
        let (second, fresh) = book
            .assign(&lihv6(), 1_010, std::slice::from_ref(&first))
            .unwrap();

        assert_ne!(first, second);
        assert_eq!(second, "lihv-6s-2");
        assert!(fresh);
        assert_eq!(book.all().len(), 2);
    }

    #[test]
    fn a_pack_moved_from_one_socket_to_the_other_is_still_the_same_pack() {
        // The first run has finished, so nothing is in use and there is no
        // reason to invent a second battery.
        let mut book = PackBook::new();
        let (first, _) = book.assign(&lihv6(), 1_000, &[]).unwrap();
        let (second, fresh) = book.assign(&lihv6(), 5_000, &[]).unwrap();
        assert_eq!(first, second);
        assert!(!fresh);
        assert_eq!(book.all().len(), 1);
    }

    #[test]
    fn a_different_shape_is_a_different_pack() {
        let mut book = PackBook::new();
        book.assign(&lihv6(), 1_000, &[]).unwrap();
        let (id, fresh) = book
            .assign(&Fingerprint::new("LiPo", 4), 2_000, &[])
            .unwrap();
        assert_eq!(id, "lipo-4s");
        assert!(fresh);
        assert_eq!(book.all().len(), 2);
    }

    #[test]
    fn a_pack_scanned_at_the_shelf_goes_by_its_serial_until_it_has_a_shape() {
        // Nothing has told us the chemistry or the cell count yet, so the
        // serial is all there is to call it. "0S pack" is not a name.
        let mut book = PackBook::new();
        let (id, fresh) = book.for_serial("PK-0007", &Fingerprint::default(), 1_000);
        assert!(fresh);
        assert_eq!(book.get(&id).unwrap().name, "PK-0007");
        assert_eq!(book.get(&id).unwrap().serial.as_deref(), Some("PK-0007"));
        assert!(!id.contains("0s"), "{id} should not claim nought cells");
    }

    #[test]
    fn the_shape_is_filled_in_the_moment_the_charger_says_what_it_is() {
        let mut book = PackBook::new();
        let (id, _) = book.for_serial("PK-0007", &Fingerprint::default(), 1_000);
        let (again, fresh) = book.for_serial("PK-0007", &lihv6(), 2_000);

        assert_eq!(id, again, "the same pack, now better described");
        assert!(!fresh);
        assert_eq!(book.get(&id).unwrap().fingerprint, lihv6());
        assert_eq!(book.get(&id).unwrap().name, "6S LiHV");
    }

    #[test]
    fn a_name_the_owner_chose_survives_learning_the_shape() {
        let mut book = PackBook::new();
        let (id, _) = book.for_serial("PK-0007", &Fingerprint::default(), 1_000);
        book.get_mut(&id).unwrap().name = "Left wing".to_string();
        book.for_serial("PK-0007", &lihv6(), 2_000);
        assert_eq!(book.get(&id).unwrap().name, "Left wing");
    }

    #[test]
    fn a_serial_is_taken_at_face_value_over_a_matching_shape() {
        // Two 6S LiHV packs, one scanned. The scanned one must never be
        // handed to a run by elimination, or a fact gets overwritten by an
        // inference.
        let mut book = PackBook::new();
        let (scanned, _) = book.for_serial("PK-0007", &lihv6(), 1_000);
        let (guessed, fresh) = book.assign(&lihv6(), 2_000, &[]).unwrap();

        assert_ne!(scanned, guessed);
        assert!(
            fresh,
            "the guess invents its own rather than taking the named one"
        );
    }

    #[test]
    fn an_empty_socket_is_not_a_pack() {
        let mut book = PackBook::new();
        assert_eq!(
            book.assign(&Fingerprint::new("unknown", 0), 1_000, &[]),
            None
        );
        assert!(book.all().is_empty());
    }
}
