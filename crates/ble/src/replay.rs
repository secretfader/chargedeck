//! A recorded session, behind the same [`Link`] boundary a radio is.
//!
//! This is what makes the decoder testable without a charger, a battery and a
//! bench. A capture taken once can be replayed as many times as it takes to
//! get the field offsets right, and a capture that caught something odd
//! becomes a regression test for the fix.
//!
//! Writes are recorded and otherwise ignored. Replaying a session cannot
//! answer what the charger would have said in reply to a command it was never
//! sent, and pretending otherwise would manufacture evidence. [`Replay::sent`]
//! lets a test assert what was written.

use std::time::Duration;

use crate::capture::{Capture, Event};
use crate::{Characteristic, Link, Notification, Properties, Uuid};

/// Why a replay operation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The capture ran out of events.
    Finished,
    /// A read was attempted, which a replay cannot answer.
    CannotRead(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Finished => write!(f, "the capture has no more events"),
            Error::CannotRead(uuid) => write!(
                f,
                "a replay cannot read {uuid}: only what the charger pushed was recorded"
            ),
        }
    }
}

impl std::error::Error for Error {}

/// A capture, played back as though it were a charger.
#[derive(Debug)]
pub struct Replay {
    events: Vec<Event>,
    next: usize,
    discovered: Vec<Characteristic>,
    sent: Vec<(Uuid, Vec<u8>)>,
    /// Whether to wait out the real gaps between events.
    ///
    /// Off by default: a test should not take as long as the charge did. On
    /// for `chargedeck replay --live`, which is how the display code gets
    /// exercised at something like the real cadence.
    paced: bool,
}

impl Replay {
    /// Play back everything the charger pushed in a capture.
    ///
    /// The characteristics are synthesised from the capture itself, since a
    /// recorded session is proof that those existed and notified.
    pub fn new(capture: &Capture) -> Self {
        let events: Vec<Event> = capture.from_device().cloned().collect();
        let mut seen: Vec<Uuid> = Vec::new();
        for event in &events {
            if !seen.contains(&event.characteristic) {
                seen.push(event.characteristic);
            }
        }
        let discovered = seen
            .into_iter()
            .map(|uuid| Characteristic {
                service: Uuid::nil(),
                uuid,
                properties: Properties {
                    notify: true,
                    ..Properties::default()
                },
            })
            .collect();
        Self {
            events,
            next: 0,
            discovered,
            sent: Vec::new(),
            paced: false,
        }
    }

    /// Wait out the real gaps between events during playback.
    pub fn paced(mut self, paced: bool) -> Self {
        self.paced = paced;
        self
    }

    /// Everything a caller wrote during the replay.
    pub fn sent(&self) -> &[(Uuid, Vec<u8>)] {
        &self.sent
    }

    /// How many events are left.
    pub fn remaining(&self) -> usize {
        self.events.len().saturating_sub(self.next)
    }
}

impl Link for Replay {
    type Error = Error;

    async fn connect(&mut self) -> Result<(), Self::Error> {
        self.next = 0;
        Ok(())
    }

    async fn disconnect(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }

    fn survey(&self) -> &[Characteristic] {
        &self.discovered
    }

    async fn subscribe_all(&mut self) -> Result<Vec<Uuid>, Self::Error> {
        Ok(self
            .discovered
            .iter()
            .map(|characteristic| characteristic.uuid)
            .collect())
    }

    async fn read(&mut self, characteristic: &Uuid) -> Result<Vec<u8>, Self::Error> {
        Err(Error::CannotRead(crate::short(characteristic)))
    }

    async fn write(&mut self, characteristic: &Uuid, data: &[u8]) -> Result<(), Self::Error> {
        self.sent.push((*characteristic, data.to_vec()));
        Ok(())
    }

    async fn next(&mut self, _timeout: Duration) -> Result<Option<Notification>, Self::Error> {
        let Some(event) = self.events.get(self.next) else {
            return Err(Error::Finished);
        };
        if self.paced {
            let previous = self
                .next
                .checked_sub(1)
                .and_then(|index| self.events.get(index))
                .map_or(Duration::ZERO, |event| event.at);
            tokio::time::sleep(event.at.saturating_sub(previous)).await;
        }
        self.next += 1;
        Ok(Some(Notification {
            characteristic: event.characteristic,
            value: event.bytes.clone(),
            at: event.at,
        }))
    }

    async fn connected(&self) -> bool {
        self.remaining() > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::parse_uuid;

    fn capture() -> Capture {
        Capture::parse(
            "\
0.000 <- FFF1 01 02
0.500 -> FFF2 AA
1.000 <- FFF1 03 04
",
        )
        .unwrap()
    }

    #[tokio::test]
    async fn a_replay_pushes_what_the_charger_pushed_and_nothing_else() {
        let mut link = Replay::new(&capture());
        link.connect().await.unwrap();
        assert_eq!(link.remaining(), 2);

        let first = link.next(Duration::ZERO).await.unwrap().unwrap();
        assert_eq!(first.value, vec![0x01, 0x02]);
        let second = link.next(Duration::ZERO).await.unwrap().unwrap();
        assert_eq!(second.value, vec![0x03, 0x04]);
        assert_eq!(link.next(Duration::ZERO).await, Err(Error::Finished));
    }

    #[tokio::test]
    async fn writes_are_recorded_rather_than_answered() {
        let mut link = Replay::new(&capture());
        let target = parse_uuid("FFF2").unwrap();
        link.write(&target, &[0xAA, 0x55]).await.unwrap();
        assert_eq!(link.sent(), &[(target, vec![0xAA, 0x55])]);
    }

    #[tokio::test]
    async fn a_read_refuses_rather_than_inventing_a_value() {
        let mut link = Replay::new(&capture());
        assert!(link.read(&parse_uuid("FFF1").unwrap()).await.is_err());
    }

    #[test]
    fn the_characteristics_come_from_the_capture() {
        let link = Replay::new(&capture());
        assert_eq!(link.survey().len(), 1);
        assert!(link.survey()[0].properties.notify);
    }
}
