//! The on disk shape of a recorded session.
//!
//! Plain text, one event per line, because the first thing anyone does with a
//! capture of an unknown protocol is read it, grep it and diff two of them
//! against each other. A binary or deeply nested format would need a tool
//! before it could answer "which byte changed when I plugged the battery in",
//! and that question is the entire job right now.
//!
//! ```text
//! # chargedeck capture v1
//! # device: OVONIC-X1 (PeripheralId(...))
//! # recorded: 2026-11-11T22:30:00Z
//!     0.000 -> FFF2 AA 55 01 00 56
//!     0.146 <- FFF1 AA 55 01 18 00 00 10 2E ...
//! ```
//!
//! The timestamp is seconds since the link came up. `->` is what was sent to
//! the charger and `<-` is what it pushed back, so a handshake reads in order
//! down the page.

use std::fmt::Write as _;
use std::time::Duration;

use crate::{hex, short, unhex, Notification, Uuid};

/// The format version written into the header.
const VERSION: u32 = 1;

/// Which way one event went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Sent to the charger.
    ToDevice,
    /// Pushed or read back from the charger.
    FromDevice,
}

impl Direction {
    /// The arrow written in the file.
    fn arrow(self) -> &'static str {
        match self {
            Direction::ToDevice => "->",
            Direction::FromDevice => "<-",
        }
    }
}

/// One recorded event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// How long after the link came up it happened.
    pub at: Duration,
    /// Which way it went.
    pub direction: Direction,
    /// Which characteristic it was on.
    pub characteristic: Uuid,
    /// The bytes, exactly as they were on the wire.
    pub bytes: Vec<u8>,
}

impl Event {
    /// Record a notification as it arrived.
    pub fn pushed(notification: &Notification) -> Self {
        Self {
            at: notification.at,
            direction: Direction::FromDevice,
            characteristic: notification.characteristic,
            bytes: notification.value.clone(),
        }
    }

    /// The one line form written to the file.
    pub fn line(&self) -> String {
        format!(
            "{:>9.3} {} {} {}",
            self.at.as_secs_f64(),
            self.direction.arrow(),
            short(&self.characteristic),
            hex(&self.bytes)
        )
    }
}

/// A whole recorded session.
#[derive(Debug, Clone, Default)]
pub struct Capture {
    /// What the device called itself, if anything.
    pub device: Option<String>,
    /// When the recording started, as an RFC 3339 timestamp.
    pub recorded: Option<String>,
    /// Every event, in the order it happened.
    pub events: Vec<Event>,
}

/// Why a capture file could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    /// Which line, counting from one, so the message points at the file.
    pub line: usize,
    /// What was wrong with it.
    pub problem: String,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.problem)
    }
}

impl std::error::Error for ParseError {}

impl Capture {
    /// Render the whole session back to the text form.
    pub fn render(&self) -> String {
        let mut out = format!("# chargedeck capture v{VERSION}\n");
        if let Some(device) = &self.device {
            let _ = writeln!(out, "# device: {device}");
        }
        if let Some(recorded) = &self.recorded {
            let _ = writeln!(out, "# recorded: {recorded}");
        }
        for event in &self.events {
            let _ = writeln!(out, "{}", event.line());
        }
        out
    }

    /// Read a session back from the text form.
    ///
    /// Unknown header keys are ignored rather than rejected, so a capture
    /// annotated by hand with what was happening at the bench still loads.
    /// That annotation is often the most valuable part of the file.
    pub fn parse(text: &str) -> Result<Self, ParseError> {
        let mut capture = Capture::default();
        for (index, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(comment) = line.strip_prefix('#') {
                let comment = comment.trim();
                if let Some(device) = comment.strip_prefix("device:") {
                    capture.device = Some(device.trim().to_string());
                } else if let Some(recorded) = comment.strip_prefix("recorded:") {
                    capture.recorded = Some(recorded.trim().to_string());
                }
                continue;
            }
            capture
                .events
                .push(parse_event(line).map_err(|problem| ParseError {
                    line: index + 1,
                    problem,
                })?);
        }
        Ok(capture)
    }

    /// Only the events the charger sent, which is what a decoder is fed.
    pub fn from_device(&self) -> impl Iterator<Item = &Event> {
        self.events
            .iter()
            .filter(|event| event.direction == Direction::FromDevice)
    }
}

/// Parse one event line.
fn parse_event(line: &str) -> Result<Event, String> {
    let mut fields = line.split_whitespace();
    let at: f64 = fields
        .next()
        .ok_or("the line is empty")?
        .parse()
        .map_err(|_| "the first field is not a timestamp in seconds".to_string())?;
    let direction = match fields.next() {
        Some("->") => Direction::ToDevice,
        Some("<-") => Direction::FromDevice,
        Some(other) => return Err(format!("{other:?} is not -> or <-")),
        None => return Err("the line has no direction".to_string()),
    };
    let characteristic = fields.next().ok_or("the line has no characteristic")?;
    let characteristic = parse_uuid(characteristic)?;
    let bytes = unhex(&fields.collect::<Vec<_>>().join(" "))?;
    Ok(Event {
        at: Duration::from_secs_f64(at.max(0.0)),
        direction,
        characteristic,
        bytes,
    })
}

/// Accept either the 16 bit short form or a whole UUID.
///
/// The inverse of [`short`], so a capture round trips.
pub fn parse_uuid(text: &str) -> Result<Uuid, String> {
    if text.len() == 4 {
        let value = u16::from_str_radix(text, 16)
            .map_err(|_| format!("{text:?} is four characters but not hex"))?;
        return Ok(Uuid::from_fields(
            u32::from(value),
            0x0000,
            0x1000,
            &[0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B, 0x34, 0xFB],
        ));
    }
    Uuid::parse_str(text).map_err(|_| format!("{text:?} is not a UUID"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Capture {
        Capture {
            device: Some("OVONIC-X1".to_string()),
            recorded: Some("2026-11-11T22:30:00Z".to_string()),
            events: vec![
                Event {
                    at: Duration::from_millis(0),
                    direction: Direction::ToDevice,
                    characteristic: parse_uuid("FFF2").unwrap(),
                    bytes: vec![0xAA, 0x55],
                },
                Event {
                    at: Duration::from_millis(146),
                    direction: Direction::FromDevice,
                    characteristic: parse_uuid("FFF1").unwrap(),
                    bytes: vec![0x0F, 0x03, 0x10, 0x2E],
                },
            ],
        }
    }

    #[test]
    fn a_capture_round_trips_through_the_text_form() {
        let original = sample();
        let reloaded = Capture::parse(&original.render()).unwrap();
        assert_eq!(reloaded.device, original.device);
        assert_eq!(reloaded.recorded, original.recorded);
        assert_eq!(reloaded.events, original.events);
    }

    #[test]
    fn hand_written_annotations_survive_a_reload() {
        let text = "\
# chargedeck capture v1
# device: OVONIC-X1
# note: 4S pack plugged into channel A here
    0.000 <- FFF1 0F 03
";
        let capture = Capture::parse(text).unwrap();
        assert_eq!(capture.device.as_deref(), Some("OVONIC-X1"));
        assert_eq!(capture.events.len(), 1);
    }

    #[test]
    fn a_bad_line_names_its_own_number() {
        let text = "0.0 <- FFF1 0F\nnonsense\n";
        let error = Capture::parse(text).unwrap_err();
        assert_eq!(error.line, 2);
    }

    #[test]
    fn only_the_chargers_own_bytes_reach_a_decoder() {
        let capture = sample();
        let from_device: Vec<_> = capture.from_device().collect();
        assert_eq!(from_device.len(), 1);
        assert_eq!(from_device[0].bytes, vec![0x0F, 0x03, 0x10, 0x2E]);
    }
}
