//! Candidate request frames, for a charger that says nothing until asked.
//!
//! The X1 Ultra subscribes happily and then stays silent, so something has to
//! be written to FFF2 before it will talk. Nothing documents what, and the
//! phone app asks for no password or PIN when it adds the charger, so there is
//! no authentication step to get past: whatever the app writes first is an
//! ordinary request and a request is a thing that can be guessed.
//!
//! The guesses below are families rather than one offs, because the useful
//! answer is not "this exact frame worked" but "this charger speaks the
//! `0F len cmd` family", which turns the remaining work into a short sweep.
//! Each one records why it is worth trying, so a candidate that never works
//! can be removed on evidence rather than kept forever out of superstition.
//!
//! # Why this is safe to run on an idle charger
//!
//! Everything here is a read shaped request: short frames, no current or
//! voltage values, no program parameters. A charger that misparses one should
//! answer with an error or ignore it. Nothing in this list resembles a start
//! command, and nothing is tried with a pack connected unless the person
//! running it put one there, which is why `probe` is the idle bench tool and
//! `capture` is the one for a running charge.

use crate::frame::Checksum;

/// One frame worth writing, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// A short name, printed in the report.
    pub name: String,
    /// The bytes to write.
    pub bytes: Vec<u8>,
    /// Why this is worth a try.
    pub why: &'static str,
}

impl Candidate {
    /// A candidate with literal bytes.
    fn new(name: impl Into<String>, bytes: Vec<u8>, why: &'static str) -> Self {
        Self {
            name: name.into(),
            bytes,
            why,
        }
    }
}

/// `0F len cmd ... sum`, the shape hobby charger firmware tends to use.
///
/// The length counts the whole frame and the check is a plain eight bit sum,
/// which is the commonest pairing in this corner of the hobby. The command
/// byte is what is being swept.
fn zero_f(command: u8) -> Candidate {
    let mut bytes = vec![0x0F, 0x04, command];
    bytes.extend_from_slice(&Checksum::Sum8.of(&bytes));
    Candidate::new(
        format!("0F family, command {command:#04X}"),
        bytes,
        "the framing used across several hobby charger protocols: 0F, length, command, sum",
    )
}

/// `AA 55 cmd len ... xor`, the other common shape.
fn aa55(command: u8) -> Candidate {
    let mut bytes = vec![0xAA, 0x55, command, 0x01];
    bytes.extend_from_slice(&Checksum::Xor8.of(&bytes[2..]));
    Candidate::new(
        format!("AA55 family, command {command:#04X}"),
        bytes,
        "a two byte sync pattern with an exclusive or check, common on Chinese BLE modules",
    )
}

/// A Modbus read of the first holding registers.
///
/// Worth one try because a charger built around an off the shelf meter chip
/// sometimes exposes it unchanged, and Modbus is self evident when it answers:
/// the reply is the request's first two bytes followed by a byte count.
fn modbus(registers: u8) -> Candidate {
    let mut bytes = vec![0x01, 0x03, 0x00, 0x00, 0x00, registers];
    bytes.extend_from_slice(&Checksum::Crc16Modbus.of(&bytes));
    Candidate::new(
        format!("modbus, read {registers} registers"),
        bytes,
        "a charger built on a stock meter chip may expose Modbus unchanged",
    )
}

/// The curated list, in the order worth trying.
///
/// Ordered by how much a hit would tell us, not by how likely it is. A hit on
/// a framed family identifies the whole protocol shape; a hit on a bare byte
/// tells us only that something happened.
pub fn candidates() -> Vec<Candidate> {
    let mut list = Vec::new();

    // The commands most likely to mean "tell me everything": zero, one, and
    // the low numbers a firmware author reaches for first.
    for command in [0x00, 0x01, 0x02, 0x03, 0x05, 0x10, 0xF0] {
        list.push(zero_f(command));
    }
    for command in [0x00, 0x01, 0x02, 0x03] {
        list.push(aa55(command));
    }
    for registers in [0x08, 0x20] {
        list.push(modbus(registers));
    }

    list.push(Candidate::new(
        "FF 01 00 FE",
        vec![0xFF, 0x01, 0x00, 0xFE],
        "the opening frame of another Bluetooth charger whose protocol was published",
    ));
    list.push(Candidate::new(
        "ASCII 123456",
        b"123456".to_vec(),
        "the default password that same charger wanted, sent as plain text",
    ));
    list.push(Candidate::new(
        "AT newline",
        b"AT\r\n".to_vec(),
        "a transparent serial module passes text straight through to the firmware",
    ));
    list.push(Candidate::new(
        "5A A5 01",
        vec![0x5A, 0xA5, 0x01, 0x00, 0x5B],
        "a third sync pattern seen on this class of module",
    ));
    list.push(Candidate::new(
        "single byte 00",
        vec![0x00],
        "the shortest thing that can be written at all, as a control",
    ));

    list
}

/// Every single byte, as a last resort sweep.
///
/// 256 writes. Worth doing once when nothing else answers, because a request
/// as short as one byte is real: the module may be a transparent serial bridge
/// with firmware behind it that polls on any traffic at all.
pub fn byte_sweep() -> Vec<Candidate> {
    (0x00..=0xFFu8)
        .map(|byte| {
            Candidate::new(
                format!("byte {byte:#04X}"),
                vec![byte],
                "a single byte, swept",
            )
        })
        .collect()
}

/// Every command in the `0F len cmd sum` family.
pub fn zero_f_sweep() -> Vec<Candidate> {
    (0x00..=0xFFu8).map(zero_f).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_curated_list_is_all_short_read_shaped_frames() {
        for candidate in candidates() {
            assert!(
                !candidate.bytes.is_empty() && candidate.bytes.len() <= 8,
                "{} is {} bytes, which is too long to be a read request",
                candidate.name,
                candidate.bytes.len()
            );
        }
    }

    #[test]
    fn the_framed_families_carry_a_check_that_verifies() {
        let frame = zero_f(0x03).bytes;
        assert_eq!(frame, vec![0x0F, 0x04, 0x03, 0x16]);
        assert!(Checksum::Sum8.verify(&frame, 0));

        let frame = aa55(0x02).bytes;
        assert!(Checksum::Xor8.verify(&frame, 2));

        let frame = modbus(0x08).bytes;
        assert!(Checksum::Crc16Modbus.verify(&frame, 0));
    }

    #[test]
    fn the_sweeps_cover_every_command_exactly_once() {
        assert_eq!(byte_sweep().len(), 256);
        assert_eq!(zero_f_sweep().len(), 256);
        let names: std::collections::BTreeSet<String> =
            zero_f_sweep().into_iter().map(|c| c.name).collect();
        assert_eq!(names.len(), 256);
    }
}
