//! Framing, field analysis and telemetry decoding for the Ovonic X1 Ultra.
//!
//! Sans IO. Nothing in here opens a radio or reads a clock: it takes bytes and
//! hands back readings, which is what makes the whole protocol testable from a
//! recorded capture rather than from a bench with a battery on charge.
//!
//! # The state of play
//!
//! The X1 Ultra's Bluetooth protocol is published nowhere, so it had to be
//! worked out. [`ovonic`] is the answer and is what everything uses now.
//! [`frame`] and [`analyze`] are the tools that found it, kept because the
//! job is not quite finished: see `docs/unknowns.md`. The modules are in the
//! order that work happens:
//!
//! 1. [`frame`] works out where frames begin and end, and which integrity
//!    check they carry. A checksum that validates every frame in a long
//!    capture is the proof that the boundaries are right.
//! 2. [`analyze`] works out what the bytes inside mean, by testing every
//!    offset against what a charger could physically be reporting.
//! 3. [`ovonic`] is the protocol itself, now that it is known: framing, the
//!    commands, and the field map for every reply.
//! 4. [`telemetry`] is the output shape, fixed independently of the wire
//!    format so that churn in the map stops at the decoder.
//!
//! Findings go in `docs/protocol.md`, and the captures that prove them go in
//! `captures/`. Anything still a guess goes in `docs/unknowns.md`.

pub mod analyze;
pub mod frame;
pub mod ovonic;
pub mod probe;
pub mod telemetry;

pub use telemetry::{Activity, Channel, Chemistry};
