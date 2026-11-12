//! Framing and integrity checks, including how to work out which one is in use.
//!
//! BLE delivers whatever fits an ATT packet, so a charger frame and a
//! notification are not the same thing: a long status can arrive in several
//! pieces and two short ones can share a packet. [`Framer`] turns a stream of
//! notifications back into frames.
//!
//! Which framing is in use is itself unknown here, so this module does two
//! jobs. [`Framer`] applies a [`Framing`] once it is known, and
//! [`guess_framing`] and [`guess_checksum`] work it out from a capture. The
//! second job exists because a guessed checksum is the strongest evidence
//! available that a frame boundary was found in the right place: a scheme that
//! validates every frame in a long capture is almost certainly the real one,
//! and the odds of that happening by accident fall off a cliff with frame
//! count.

/// How a frame is delimited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Framing {
    /// The bytes every frame starts with.
    pub sync: Vec<u8>,
    /// Where the length lives, and what it counts.
    pub length: Option<Length>,
    /// How many bytes of check sit at the end.
    pub trailer: usize,
}

/// Where a frame's length is written and what it includes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Length {
    /// Offset of the length byte from the start of the frame.
    pub at: usize,
    /// How many bytes to add to the length to get the whole frame.
    ///
    /// Positive where the length counts only the payload, zero where it counts
    /// the whole frame. Every protocol in this class disagrees about this and
    /// it is the single most common reason a framer is off by a byte.
    pub extra: usize,
}

/// A frame lifted out of the stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// Every byte of it, sync and check included.
    pub bytes: Vec<u8>,
    /// Whether the check at the end verified, where the scheme is known.
    pub checked: Option<bool>,
}

impl Frame {
    /// The byte most of these protocols use as a message type.
    ///
    /// The first byte after the sync pattern. A guess, labelled as one: it is
    /// used only to group frames for analysis, where being wrong costs a worse
    /// grouping and nothing else.
    pub fn opcode(&self, framing: &Framing) -> Option<u8> {
        self.bytes.get(framing.sync.len()).copied()
    }
}

/// An integrity check scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checksum {
    /// Every body byte exclusive ored together.
    Xor8,
    /// Every body byte added, truncated to eight bits.
    Sum8,
    /// The two's complement of that sum, which some vendors use instead.
    Sum8Negated,
    /// Dallas and Maxim's CRC-8, polynomial 0x31 reflected.
    Crc8Maxim,
    /// CRC-16/MODBUS, little endian on the wire.
    Crc16Modbus,
    /// The same, big endian on the wire.
    Crc16ModbusBe,
}

impl Checksum {
    /// Every scheme, in the order they are worth trying.
    pub const ALL: [Checksum; 6] = [
        Checksum::Xor8,
        Checksum::Sum8,
        Checksum::Sum8Negated,
        Checksum::Crc8Maxim,
        Checksum::Crc16Modbus,
        Checksum::Crc16ModbusBe,
    ];

    /// How many bytes it occupies on the wire.
    pub fn width(self) -> usize {
        match self {
            Checksum::Xor8 | Checksum::Sum8 | Checksum::Sum8Negated | Checksum::Crc8Maxim => 1,
            Checksum::Crc16Modbus | Checksum::Crc16ModbusBe => 2,
        }
    }

    /// Compute the check over a body.
    pub fn of(self, body: &[u8]) -> Vec<u8> {
        match self {
            Checksum::Xor8 => vec![body.iter().fold(0u8, |check, byte| check ^ byte)],
            Checksum::Sum8 => vec![body
                .iter()
                .fold(0u8, |check, byte| check.wrapping_add(*byte))],
            Checksum::Sum8Negated => {
                vec![body
                    .iter()
                    .fold(0u8, |check, byte| check.wrapping_add(*byte))
                    .wrapping_neg()]
            }
            Checksum::Crc8Maxim => vec![crc8_maxim(body)],
            Checksum::Crc16Modbus => crc16_modbus(body).to_le_bytes().to_vec(),
            Checksum::Crc16ModbusBe => crc16_modbus(body).to_be_bytes().to_vec(),
        }
    }

    /// Whether a frame's trailing bytes match the body in front of them.
    ///
    /// `skip` is how many leading bytes the check does not cover, which is
    /// usually the sync pattern but not always, so it is the caller's to say.
    pub fn verify(self, frame: &[u8], skip: usize) -> bool {
        let width = self.width();
        if frame.len() < skip + width + 1 {
            return false;
        }
        let split = frame.len() - width;
        self.of(&frame[skip..split]) == frame[split..]
    }
}

impl std::fmt::Display for Checksum {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Checksum::Xor8 => "xor8",
            Checksum::Sum8 => "sum8",
            Checksum::Sum8Negated => "sum8 negated",
            Checksum::Crc8Maxim => "crc8 maxim",
            Checksum::Crc16Modbus => "crc16 modbus, little endian",
            Checksum::Crc16ModbusBe => "crc16 modbus, big endian",
        };
        write!(f, "{name}")
    }
}

/// Dallas and Maxim's CRC-8.
fn crc8_maxim(body: &[u8]) -> u8 {
    let mut crc = 0u8;
    for byte in body {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0x8C
            } else {
                crc >> 1
            };
        }
    }
    crc
}

/// CRC-16/MODBUS.
fn crc16_modbus(body: &[u8]) -> u16 {
    let mut crc = 0xFFFFu16;
    for byte in body {
        crc ^= u16::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xA001
            } else {
                crc >> 1
            };
        }
    }
    crc
}

/// Reassembles frames out of a stream of notification payloads.
///
/// Holds a buffer, because a frame can straddle two notifications. Bytes
/// before the first sync pattern are discarded, which is what should happen
/// when a subscription starts in the middle of a frame.
#[derive(Debug)]
pub struct Framer {
    framing: Framing,
    checksum: Option<Checksum>,
    /// How many leading bytes the checksum does not cover.
    skip: usize,
    buffer: Vec<u8>,
    /// Bytes thrown away for not being inside a frame.
    ///
    /// Counted rather than ignored, because a framer quietly discarding half
    /// the stream looks exactly like a charger that says little, and those
    /// need opposite fixes.
    discarded: usize,
}

impl Framer {
    /// A framer for a known framing.
    pub fn new(framing: Framing, checksum: Option<Checksum>, skip: usize) -> Self {
        Self {
            framing,
            checksum,
            skip,
            buffer: Vec::new(),
            discarded: 0,
        }
    }

    /// Feed one notification payload in and take out whatever frames completed.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Frame> {
        self.buffer.extend_from_slice(bytes);
        let mut frames = Vec::new();
        loop {
            match self.take() {
                Taken::Frame(frame) => frames.push(frame),
                Taken::Resynced => continue,
                Taken::NeedMore => break,
            }
        }
        frames
    }

    /// How many bytes have been discarded as not being inside a frame.
    pub fn discarded(&self) -> usize {
        self.discarded
    }

    /// How many bytes are waiting for the rest of their frame.
    pub fn pending(&self) -> usize {
        self.buffer.len()
    }

    /// Pull one frame off the front of the buffer, if there is a whole one.
    fn take(&mut self) -> Taken {
        let sync = &self.framing.sync;
        if !sync.is_empty() {
            match find(&self.buffer, sync) {
                Some(0) => {}
                Some(at) => {
                    self.buffer.drain(..at);
                    self.discarded += at;
                }
                None => {
                    // Keep the last few bytes: a sync pattern can straddle two
                    // notifications, and dropping the whole buffer here would
                    // lose the frame that follows it.
                    let keep = sync.len().saturating_sub(1).min(self.buffer.len());
                    let drop = self.buffer.len() - keep;
                    self.buffer.drain(..drop);
                    self.discarded += drop;
                    return Taken::NeedMore;
                }
            }
        }

        let total = match self.framing.length {
            Some(length) => {
                let Some(stated) = self.buffer.get(length.at) else {
                    return Taken::NeedMore;
                };
                usize::from(*stated) + length.extra
            }
            // Without a length field there is nothing to say where this frame
            // ends except the start of the next one, so wait for that.
            None => match find(&self.buffer[sync.len().max(1)..], sync) {
                Some(at) => at + sync.len().max(1),
                None => return Taken::NeedMore,
            },
        };

        if total == 0 {
            // A stated length of zero would spin forever. Drop the first byte
            // so the next pass finds the following sync pattern instead.
            self.buffer.drain(..1);
            self.discarded += 1;
            return Taken::Resynced;
        }
        if self.buffer.len() < total {
            return Taken::NeedMore;
        }

        let bytes: Vec<u8> = self.buffer.drain(..total).collect();
        let checked = self
            .checksum
            .map(|checksum| checksum.verify(&bytes, self.skip));
        Taken::Frame(Frame { bytes, checked })
    }
}

/// What one attempt to pull a frame produced.
enum Taken {
    /// A whole frame.
    Frame(Frame),
    /// No frame, but bytes were discarded, so another attempt may find one.
    Resynced,
    /// No frame, and nothing more can be done until more bytes arrive.
    NeedMore,
}

/// The first offset at which `needle` appears in `haystack`.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    (0..=haystack.len() - needle.len()).find(|&at| &haystack[at..at + needle.len()] == needle)
}

/// A framing the evidence supports, and how well.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FramingGuess {
    /// The framing itself.
    pub framing: Framing,
    /// How many payloads started with the sync pattern.
    pub starts: usize,
    /// Out of how many.
    pub payloads: usize,
}

/// Work out what every payload starts with.
///
/// Reports the longest common prefix shared by a worthwhile majority of the
/// payloads, which is what a sync pattern looks like from the outside. One
/// payload cannot establish a sync pattern, so a short capture gets an empty
/// answer rather than a confident wrong one.
pub fn guess_framing(payloads: &[Vec<u8>]) -> Vec<FramingGuess> {
    let usable: Vec<&Vec<u8>> = payloads.iter().filter(|bytes| bytes.len() > 2).collect();
    if usable.len() < 3 {
        return Vec::new();
    }

    let mut guesses = Vec::new();
    for width in (1..=2).rev() {
        // Count prefixes rather than intersecting them, so a stream carrying
        // two message types with different first bytes still yields the one
        // that dominates instead of nothing at all.
        let mut counts: std::collections::BTreeMap<Vec<u8>, usize> =
            std::collections::BTreeMap::new();
        for bytes in &usable {
            if bytes.len() >= width {
                *counts.entry(bytes[..width].to_vec()).or_default() += 1;
            }
        }
        let Some((prefix, starts)) = counts.into_iter().max_by_key(|(_, count)| *count) else {
            continue;
        };
        // Two thirds, because a sync pattern that only half the frames share
        // is not a sync pattern, it is an opcode that happens to be common.
        if starts * 3 < usable.len() * 2 {
            continue;
        }
        guesses.push(FramingGuess {
            framing: Framing {
                sync: prefix,
                length: None,
                trailer: 0,
            },
            starts,
            payloads: usable.len(),
        });
    }
    guesses
}

/// A checksum scheme the evidence supports, and how well.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChecksumGuess {
    /// Which scheme.
    pub checksum: Checksum,
    /// How many leading bytes it did not cover.
    pub skip: usize,
    /// How many frames it validated.
    pub passed: usize,
    /// Out of how many it was tried on.
    pub tried: usize,
}

impl ChecksumGuess {
    /// Whether this is strong enough to act on.
    ///
    /// Every frame, and enough frames that agreement is not luck. A one byte
    /// check matches by chance one time in 256, so four frames all passing is
    /// already a four billion to one coincidence; six is the number here
    /// because a capture that short is cheap to retake.
    pub fn convincing(&self) -> bool {
        self.passed == self.tried && self.tried >= 6
    }
}

/// Try every checksum scheme against every plausible coverage, best first.
///
/// Only schemes that validated at least one frame are reported, so an empty
/// result means the frames carry no check this knows about, or that the frame
/// boundaries are wrong. Those two look the same from here and the second is
/// more often true.
pub fn guess_checksum(frames: &[Vec<u8>]) -> Vec<ChecksumGuess> {
    let usable: Vec<&Vec<u8>> = frames.iter().filter(|bytes| bytes.len() >= 4).collect();
    let mut guesses = Vec::new();
    for checksum in Checksum::ALL {
        for skip in 0..=3 {
            let tried = usable.len();
            if tried == 0 {
                continue;
            }
            let passed = usable
                .iter()
                .filter(|bytes| checksum.verify(bytes, skip))
                .count();
            if passed > 0 {
                guesses.push(ChecksumGuess {
                    checksum,
                    skip,
                    passed,
                    tried,
                });
            }
        }
    }
    guesses.sort_by(|left, right| {
        right
            .passed
            .cmp(&left.passed)
            .then(left.skip.cmp(&right.skip))
    });
    guesses
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a frame that looks like this class of protocol: sync, length,
    /// payload, xor check over everything after the sync.
    fn framed(payload: &[u8]) -> Vec<u8> {
        let mut frame = vec![0xAA, 0x55, (payload.len() + 4) as u8];
        frame.extend_from_slice(payload);
        let check = Checksum::Xor8.of(&frame[2..]);
        frame.extend_from_slice(&check);
        frame
    }

    fn framing() -> Framing {
        Framing {
            sync: vec![0xAA, 0x55],
            length: Some(Length { at: 2, extra: 0 }),
            trailer: 1,
        }
    }

    #[test]
    fn checksums_verify_what_they_computed() {
        for checksum in Checksum::ALL {
            let body = [0x01u8, 0x02, 0x03, 0xFE];
            let mut frame = body.to_vec();
            frame.extend_from_slice(&checksum.of(&body));
            assert!(checksum.verify(&frame, 0), "{checksum} failed to verify");
            frame[1] ^= 0xFF;
            assert!(
                !checksum.verify(&frame, 0),
                "{checksum} accepted a corrupt frame"
            );
        }
    }

    #[test]
    fn crc16_modbus_matches_the_published_vector() {
        // The standard check value for "123456789" under CRC-16/MODBUS.
        assert_eq!(crc16_modbus(b"123456789"), 0x4B37);
    }

    #[test]
    fn a_frame_split_across_notifications_is_put_back_together() {
        let frame = framed(&[0x10, 0x2E, 0x00]);
        let mut framer = Framer::new(framing(), Some(Checksum::Xor8), 2);
        assert!(framer.push(&frame[..3]).is_empty());
        assert!(framer.push(&frame[3..5]).is_empty());
        let frames = framer.push(&frame[5..]);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].bytes, frame);
        assert_eq!(frames[0].checked, Some(true));
        assert_eq!(framer.discarded(), 0);
        assert_eq!(framer.pending(), 0);
    }

    #[test]
    fn two_frames_in_one_notification_both_come_out() {
        let mut stream = framed(&[0x01]);
        stream.extend_from_slice(&framed(&[0x02, 0x03]));
        let mut framer = Framer::new(framing(), Some(Checksum::Xor8), 2);
        let frames = framer.push(&stream);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].opcode(&framing()), Some(0x05));
    }

    #[test]
    fn rubbish_before_the_first_sync_is_counted_rather_than_hidden() {
        let mut stream = vec![0xDE, 0xAD, 0xBE];
        stream.extend_from_slice(&framed(&[0x01]));
        let mut framer = Framer::new(framing(), Some(Checksum::Xor8), 2);
        let frames = framer.push(&stream);
        assert_eq!(frames.len(), 1);
        assert_eq!(framer.discarded(), 3);
    }

    #[test]
    fn a_stated_length_of_zero_resynchronises_instead_of_spinning() {
        let mut framer = Framer::new(framing(), None, 2);
        let mut stream = vec![0xAA, 0x55, 0x00];
        stream.extend_from_slice(&framed(&[0x07]));
        let frames = framer.push(&stream);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].bytes, framed(&[0x07]));
    }

    #[test]
    fn the_sync_pattern_is_recovered_from_a_pile_of_payloads() {
        let payloads: Vec<Vec<u8>> = (0..10).map(|n| framed(&[n, n + 1])).collect();
        let guesses = guess_framing(&payloads);
        assert_eq!(guesses[0].framing.sync, vec![0xAA, 0x55]);
        assert_eq!(guesses[0].starts, 10);
    }

    #[test]
    fn one_payload_establishes_no_sync_pattern() {
        assert!(guess_framing(&[framed(&[0x01])]).is_empty());
    }

    #[test]
    fn the_checksum_scheme_is_recovered_with_the_right_coverage() {
        let frames: Vec<Vec<u8>> = (0..12).map(|n| framed(&[n, 0x2E, n ^ 0x5A])).collect();
        let best = guess_checksum(&frames)[0];
        assert_eq!(best.checksum, Checksum::Xor8);
        assert_eq!(best.skip, 2);
        assert_eq!(best.passed, 12);
        assert!(best.convincing());
    }

    #[test]
    fn a_short_capture_is_not_convincing_even_when_it_agrees() {
        let frames: Vec<Vec<u8>> = (0..3).map(|n| framed(&[n])).collect();
        let best = guess_checksum(&frames)[0];
        assert_eq!(best.passed, best.tried);
        assert!(!best.convincing());
    }
}
