//! What the charger did, kept across months rather than seconds.
//!
//! The rest of this project answers "what is happening now". A status frame
//! arrives, it is decoded, something draws it, and it is thrown away. That is
//! the right shape for a widget and the wrong shape for every question an
//! owner actually asks about a battery: how long will this take, how many
//! times has this pack been charged, how much does it still hold, is it
//! getting worse.
//!
//! None of those can be answered from one frame. They need a record.
//!
//! # The shape of it
//!
//! [`Reading`] goes in, one per channel per poll. [`Recorder`] turns a stream
//! of them into [`Session`]s, which are runs: a charge from start to finish,
//! bounded by the charger's own clock rather than by anything this program
//! observes. [`PackBook`] decides which battery a run belongs to, because the
//! charger cannot. [`Rollup`] reduces a pile of finished sessions into the
//! numbers worth showing, and [`Eta`] uses past runs to say how long the one
//! in progress has left.
//!
//! Everything above is sans IO and pure. [`Ledger`] is the one part that
//! touches a disk, and it exists so the rest never has to.

#![forbid(unsafe_code)]

pub mod eta;
#[cfg(test)]
pub(crate) mod fixtures;
pub mod ledger;
pub mod metrics;
pub mod pack;
pub mod reading;
pub mod scan;
pub mod session;

pub use eta::{Basis, Eta};
pub use ledger::Ledger;
pub use metrics::{HealthPoint, PackHealth, Rollup};
pub use pack::{Fingerprint, Pack, PackBook};
pub use reading::{Kind, Reading, RunState};
pub use scan::{Armed, Scanned};
pub use session::{Change, Phase, Recorder, Session};
