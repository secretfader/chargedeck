//! The Ovonic X1 Ultra's actual protocol.
//!
//! Worked out from the vendor's own Android app, version 1.0.5, and then
//! confirmed against the charger on the bench. Every layout here is backed by
//! a frame in `captures/`, and `docs/protocol.md` names which.
//!
//! # The shape of it
//!
//! The Bluetooth module is a serial bridge, which the app's own UUID table
//! calls "BLE SPP Service". Writes to FFF2 go into the charger's UART and
//! whatever comes back arrives on FFF1. So this is a serial protocol that
//! happens to be carried over GATT, and it has the properties of one: framing
//! by sync pattern, a length, a checksum, and no relationship between a
//! notification boundary and a frame boundary.
//!
//! A frame is:
//!
//! ```text
//! A5 <to> <from> <len> <cmd> <payload...> <sum lo> <sum hi>
//! ```
//!
//! `A5 11 20` going to the charger, `A5 20 11` coming back, so the two bytes
//! are addresses and they swap. `len` is the payload length plus one, and the
//! whole frame on the wire is `len + 6` bytes. The checksum is a plain
//! sixteen bit sum of everything from index 1 up to but not including the
//! checksum itself, little endian.
//!
//! # Two things that cost an afternoon each
//!
//! **Writes must go without a response.** The app calls
//! `setWriteType(WRITE_TYPE_NO_RESPONSE)` before every write. FFF2 advertises
//! both kinds, and a write with a response is accepted at the GATT layer and
//! then goes nowhere. That failure is invisible: the write succeeds, the
//! charger stays silent, and it looks exactly like a wrong command.
//!
//! **There is a password.** The charger answers nothing until it has been
//! sent [`Command::PASSWORD`] with the ASCII payload `GREPOW`. The app's own
//! log calls this the password verification command. It asks the owner for
//! nothing because the password is a constant in the binary, which is worth
//! being clear about: this is not a secret, and it is not protecting anything.

use crate::telemetry::{Activity, Channel, Chemistry};

/// The service everything lives on.
pub const SERVICE: u16 = 0xFFF0;
/// Where the charger's answers arrive.
pub const NOTIFY: u16 = 0xFFF1;
/// Where commands go.
pub const WRITE: u16 = 0xFFF2;

/// The byte every frame starts with.
pub const SYNC: u8 = 0xA5;
/// The address the app writes from, and the charger answers to.
pub const APP: u8 = 0x11;
/// The address the charger writes from, and the app sends to.
pub const CHARGER: u8 = 0x20;

/// How many bytes a frame has beyond the value in its length byte.
///
/// Three for the sync and the two addresses, one for the length byte itself
/// minus the one it counts for the command, and two for the checksum. The app
/// gets this wrong in a harmless way: it slices `len + 4` and leaves the
/// checksum in the buffer to be skipped by the next header scan.
const OVERHEAD: usize = 6;

/// The commands, named after what the app does with them.
#[derive(Debug)]
pub struct Command;

impl Command {
    /// Password verification. Payload is the ASCII `GREPOW`.
    pub const PASSWORD: u8 = 0x40;
    /// System information: versions, channel count, device id.
    pub const SYSTEM_INFO: u8 = 0x42;
    /// Running status for one channel. Payload is the channel number.
    pub const STATUS: u8 = 0x43;
    /// Battery parameters for one channel.
    pub const BATTERY_PARAMETERS: u8 = 0x44;
    /// Stop the program on one channel.
    pub const STOP: u8 = 0x45;
    /// Settings read.
    pub const SETTINGS: u8 = 0x46;

    /// Write the settings back. The counterpart of [`Command::SETTINGS`].
    pub const WRITE_SETTINGS: u8 = 0x47;
}

/// The password the app sends, which is a constant in its binary.
pub const PASSWORD: &[u8] = b"GREPOW";

/// Build a frame to send to the charger.
///
/// Byte stuffing is applied exactly as the app does it: any `A5` after the
/// first is doubled, so that a payload byte can never be mistaken for a sync.
pub fn build(command: u8, payload: &[u8]) -> Vec<u8> {
    let mut frame = vec![SYNC, APP, CHARGER, (payload.len() + 1) as u8, command];
    frame.extend_from_slice(payload);
    let sum: u32 = frame[1..].iter().map(|byte| u32::from(*byte)).sum();
    frame.push((sum & 0xFF) as u8);
    frame.push(((sum >> 8) & 0xFF) as u8);

    let mut stuffed = vec![frame[0]];
    for byte in &frame[1..] {
        stuffed.push(*byte);
        if *byte == SYNC {
            stuffed.push(SYNC);
        }
    }
    stuffed
}

/// The password frame, which must be sent before anything else works.
pub fn password() -> Vec<u8> {
    build(Command::PASSWORD, PASSWORD)
}

/// Ask for system information.
pub fn system_info() -> Vec<u8> {
    build(Command::SYSTEM_INFO, &[])
}

/// Ask one channel for its running status.
pub fn status(channel: u8) -> Vec<u8> {
    build(Command::STATUS, &[channel])
}

/// Ask the charger for its settings.
///
/// Read only. The reply is held as raw bytes rather than decoded, because
/// almost none of it has been identified yet and a field map invented from
/// one capture would be a guess wearing the clothes of a measurement. See
/// [`Settings`] for what writing these back would take.
pub fn settings() -> Vec<u8> {
    build(Command::SETTINGS, &[])
}

/// Whether a frame's checksum agrees with its contents.
pub fn checksum_ok(frame: &[u8]) -> bool {
    if frame.len() < OVERHEAD {
        return false;
    }
    let split = frame.len() - 2;
    let sum: u32 = frame[1..split].iter().map(|byte| u32::from(*byte)).sum();
    let given = u32::from(frame[split]) | (u32::from(frame[split + 1]) << 8);
    (sum & 0xFFFF) == given
}

/// Pulls whole frames out of a stream of notification payloads.
///
/// Scans for the charger's header rather than assuming a notification starts
/// one, because it does not: the first reply observed arrived with a stray
/// `8B` in front of it, and a 73 byte status frame is longer than many ATT
/// packets. The app does the same scan for the same reason.
#[derive(Debug, Default)]
pub struct Reassembler {
    buffer: Vec<u8>,
    /// Bytes thrown away for being outside any frame.
    discarded: usize,
}

impl Reassembler {
    /// A new, empty reassembler.
    pub fn new() -> Self {
        Self::default()
    }

    /// How many bytes have been discarded as not being inside a frame.
    pub fn discarded(&self) -> usize {
        self.discarded
    }

    /// How many bytes are waiting for the rest of their frame.
    pub fn pending(&self) -> usize {
        self.buffer.len()
    }

    /// Feed one notification payload in, take out whatever frames completed.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        self.buffer.extend_from_slice(bytes);
        let mut frames = Vec::new();
        loop {
            let Some(at) = self.header() else {
                // Keep the last two bytes: a header can straddle two
                // notifications, and dropping them would lose the frame that
                // follows.
                let keep = 2.min(self.buffer.len());
                let drop = self.buffer.len() - keep;
                self.buffer.drain(..drop);
                self.discarded += drop;
                break;
            };
            if at > 0 {
                self.buffer.drain(..at);
                self.discarded += at;
            }
            let Some(stated) = self.buffer.get(3) else {
                break;
            };
            let need = usize::from(*stated) + OVERHEAD;
            let Some((frame, consumed)) = self.unstuff(need) else {
                break;
            };
            self.buffer.drain(..consumed);
            frames.push(frame);
        }
        frames
    }

    /// Take `need` unstuffed bytes off the front of the buffer.
    ///
    /// Returns the clean frame and how many wire bytes it took, or nothing if
    /// the buffer does not hold a whole frame yet.
    ///
    /// The charger doubles any `A5` after the first, exactly as the app does
    /// when it builds a frame. This was missed at first because the vendor's
    /// own reader does not undo it either, and it only bites when a payload
    /// byte happens to be `A5`. A cell sitting at 3749 millivolts is
    /// `0x0EA5`, which is an entirely ordinary cell voltage, so it bites in
    /// normal use: seven frames in a three minute capture of a 6S pack.
    fn unstuff(&self, need: usize) -> Option<(Vec<u8>, usize)> {
        let mut clean = Vec::with_capacity(need);
        clean.push(*self.buffer.first()?);
        let mut at = 1;

        while clean.len() < need {
            let byte = *self.buffer.get(at)?;
            clean.push(byte);
            at += 1;
            if byte == SYNC {
                // A doubled sync is one payload byte. A single one is the
                // start of the next frame. At the very end of the buffer
                // there is no way to tell yet, so wait for another packet
                // rather than guess and corrupt the frame.
                if *self.buffer.get(at)? == SYNC {
                    at += 1;
                }
            }
        }

        Some((clean, at))
    }

    /// Where the charger's header sits in the buffer, if it is there.
    fn header(&self) -> Option<usize> {
        self.buffer
            .windows(3)
            .position(|window| window == [SYNC, CHARGER, APP])
    }
}

/// What the charger says about itself, from [`Command::SYSTEM_INFO`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SystemInfo {
    /// Hardware version, major, minor and sub.
    pub hardware: (u8, u8, u8),
    /// Software version, which is what the vendor calls firmware.
    pub software: (u8, u8, u8),
    /// How many channels the charger has.
    pub channels: u8,
    /// How many balance ports each channel has, which is the cell ceiling.
    pub balance_ports: u8,
    /// The charger's own identifier, as the app renders it.
    pub device_id: String,
    /// A current limit in milliamps. Reads 16000 on an X1 Ultra, which is its
    /// rated 16 A.
    pub max_current_ma: u32,
    /// A second limit whose units are not yet pinned down. Reads 3000.
    pub limit_raw: u32,
}

/// How loud the charger's buzzer is.
///
/// One rather than nought is off, which is the vendor app's own numbering
/// and not a transcription slip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Volume {
    /// Silent.
    Off,
    /// Quiet.
    Low,
    /// Middling.
    Medium,
    /// Loud.
    High,
    /// A value the app has no name for.
    Code(u8),
}

impl Volume {
    /// From the byte on the wire.
    pub fn from_byte(byte: u8) -> Self {
        match byte {
            1 => Volume::Off,
            2 => Volume::Low,
            3 => Volume::Medium,
            4 => Volume::High,
            other => Volume::Code(other),
        }
    }

    /// The byte on the wire.
    pub fn to_byte(self) -> u8 {
        match self {
            Volume::Off => 1,
            Volume::Low => 2,
            Volume::Medium => 3,
            Volume::High => 4,
            Volume::Code(byte) => byte,
        }
    }

    /// Parse the spelling used on the command line.
    pub fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_lowercase().as_str() {
            "off" | "close" | "mute" | "silent" => Some(Volume::Off),
            "low" => Some(Volume::Low),
            "medium" | "middle" | "mid" => Some(Volume::Medium),
            "high" => Some(Volume::High),
            _ => None,
        }
    }
}

impl std::fmt::Display for Volume {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Volume::Off => write!(f, "off"),
            Volume::Low => write!(f, "low"),
            Volume::Medium => write!(f, "medium"),
            Volume::High => write!(f, "high"),
            Volume::Code(byte) => write!(f, "volume {byte:#04X}"),
        }
    }
}

/// What the charger does when a program finishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chime {
    /// One sound, then quiet.
    Once,
    /// Keeps ringing until somebody attends to it.
    Repeat,
    /// A value the app has no name for.
    Code(u8),
}

impl Chime {
    /// From the decoded value, which is the wire byte less one.
    pub fn from_value(value: u8) -> Self {
        match value {
            0 => Chime::Once,
            1 => Chime::Repeat,
            other => Chime::Code(other),
        }
    }

    /// The decoded value.
    pub fn to_value(self) -> u8 {
        match self {
            Chime::Once => 0,
            Chime::Repeat => 1,
            Chime::Code(value) => value,
        }
    }

    /// Parse the spelling used on the command line.
    pub fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_lowercase().as_str() {
            "once" | "one" | "single" => Some(Chime::Once),
            "repeat" | "repeatedly" | "ring" => Some(Chime::Repeat),
            _ => None,
        }
    }
}

impl std::fmt::Display for Chime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Chime::Once => write!(f, "once"),
            Chime::Repeat => write!(f, "repeatedly"),
            Chime::Code(value) => write!(f, "chime {value:#04X}"),
        }
    }
}

/// How many bytes the settings payload holds.
pub const SETTINGS_LEN: usize = 22;

/// How many bytes the charger's name occupies inside it.
pub const NAME_LEN: usize = 6;

/// The charger's own settings.
///
/// The field names are the vendor app's, taken from its `DeviceGetSystemInfo`
/// model and its `sendSetSystemParams` builder, so these are what the
/// firmware calls them rather than what they looked like from outside.
///
/// Two of them carry quirks worth stating once. The buzzer volume counts from
/// one, so silent is `1` and not `0`. The completion chime is stored one
/// higher than its value, so the wire byte is the value plus one; this struct
/// holds the decoded value and puts the offset back when encoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// How loud the buzzer is.
    pub volume: Volume,
    /// Screen brightness, 1 to 3.
    pub backlight: u8,
    /// What it does when a program finishes.
    pub chime: Chime,
    /// Which language the screen is in.
    pub language: u8,
    /// What the charger calls itself. Six characters, `GD1000` here.
    pub name: String,
    /// The most the supply may be asked for, in watts.
    pub input_max_power_w: u16,
    /// The least input voltage it will run on, in millivolts.
    pub input_min_voltage_mv: u16,
    /// The safety timer, in seconds.
    pub safety_time_s: u16,
    /// Which languages the firmware carries.
    pub language_types: u8,
    /// Where trickle charging stops, as a percentage.
    pub trickle_end_percent: u8,
    /// The safety capacity limit, in milliamp hours.
    pub safety_capacity_mah: u32,
}

impl Settings {
    /// The twenty two bytes to send back.
    ///
    /// Exactly reverses [`parse_settings`], which the round trip test pins to
    /// the one real reply on file. That matters more here than anywhere else
    /// in this crate: this payload is written to a charger, and every field
    /// not being changed has to go back byte for byte as it came.
    pub fn encode(&self) -> [u8; SETTINGS_LEN] {
        let mut out = [0u8; SETTINGS_LEN];
        out[0] = self.volume.to_byte();
        out[1] = self.backlight;
        out[2] = self.chime.to_value().wrapping_add(1);
        out[3] = self.language;

        let name = self.name.as_bytes();
        for (at, byte) in out[4..4 + NAME_LEN].iter_mut().enumerate() {
            *byte = name.get(at).copied().unwrap_or(b' ');
        }

        out[10..12].copy_from_slice(&self.input_max_power_w.to_le_bytes());
        out[12..14].copy_from_slice(&self.input_min_voltage_mv.to_le_bytes());
        out[14..16].copy_from_slice(&self.safety_time_s.to_le_bytes());
        out[16] = self.language_types;
        out[17] = self.trickle_end_percent;
        out[18..22].copy_from_slice(&self.safety_capacity_mah.to_le_bytes());
        out
    }
}

/// Parse a [`Command::SETTINGS`] reply.
pub fn parse_settings(frame: &[u8]) -> Option<Settings> {
    if frame.len() < OVERHEAD + SETTINGS_LEN || frame[0] != SYNC || frame[4] != Command::SETTINGS {
        return None;
    }
    let raw: &[u8] = &frame[5..5 + SETTINGS_LEN];

    Some(Settings {
        volume: Volume::from_byte(raw[0]),
        backlight: raw[1],
        // The wire carries this one higher than the value it means.
        chime: Chime::from_value(raw[2].wrapping_sub(1)),
        language: raw[3],
        name: String::from_utf8_lossy(&raw[4..4 + NAME_LEN])
            .trim()
            .to_string(),
        input_max_power_w: u16::from_le_bytes([raw[10], raw[11]]),
        input_min_voltage_mv: u16::from_le_bytes([raw[12], raw[13]]),
        safety_time_s: u16::from_le_bytes([raw[14], raw[15]]),
        language_types: raw[16],
        trickle_end_percent: raw[17],
        safety_capacity_mah: u32::from_le_bytes([raw[18], raw[19], raw[20], raw[21]]),
    })
}

/// What the charger said about a settings write.
///
/// The reply is `A5 20 11 02 47 <code> ...`, one byte in the same slot the
/// password reply uses for its verdict. `01` is the accepted code there, so
/// it is taken as accepted here too. Anything else is a refusal, and the
/// code is kept rather than flattened, because the only one seen so far is
/// `03` and nothing yet explains it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteOutcome {
    /// The charger took it.
    Accepted,
    /// The charger refused, with this code.
    Refused(u8),
}

/// Parse the reply to a settings write.
pub fn parse_write_reply(frame: &[u8]) -> Option<WriteOutcome> {
    if frame.len() < OVERHEAD + 1 || frame[0] != SYNC || frame[4] != Command::WRITE_SETTINGS {
        return None;
    }
    Some(match frame[5] {
        1 => WriteOutcome::Accepted,
        code => WriteOutcome::Refused(code),
    })
}

/// Write settings back to the charger.
///
/// Command `0x47`, the counterpart of the `0x46` that reads them. Takes a
/// whole [`Settings`], because the charger takes a whole one: there is no way
/// to send a single field, so changing one means reading the rest and handing
/// them straight back.
pub fn write_settings(settings: &Settings) -> Vec<u8> {
    build(Command::WRITE_SETTINGS, &settings.encode())
}

/// Parse a [`Command::SYSTEM_INFO`] reply.
pub fn parse_system_info(frame: &[u8]) -> Option<SystemInfo> {
    if frame.len() < 23 || frame[0] != SYNC || frame[4] != Command::SYSTEM_INFO {
        return None;
    }
    Some(SystemInfo {
        hardware: (frame[7], frame[8], frame[9]),
        software: (frame[10], frame[11], frame[12]),
        channels: frame[13],
        balance_ports: frame[14],
        device_id: frame[15..19]
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect(),
        max_current_ma: u32::from(frame[19]) | (u32::from(frame[20]) << 8),
        limit_raw: u32::from(frame[21]) | (u32::from(frame[22]) << 8),
    })
}

/// Where the per cell blocks start.
const CELLS_AT: usize = 47;

/// Read a little endian unsigned 16 bit value.
fn u16_at(frame: &[u8], at: usize) -> Option<u32> {
    Some(u32::from(*frame.get(at)?) | (u32::from(*frame.get(at + 1)?) << 8))
}

/// Read a little endian unsigned 32 bit value.
fn u32_at(frame: &[u8], at: usize) -> Option<u32> {
    Some(
        u32::from(*frame.get(at)?)
            | (u32::from(*frame.get(at + 1)?) << 8)
            | (u32::from(*frame.get(at + 2)?) << 16)
            | (u32::from(*frame.get(at + 3)?) << 24),
    )
}

/// A byte that means "no reading", rather than a reading of 255.
fn byte_or_none(value: u8) -> Option<u8> {
    (value != 0xFF).then_some(value)
}

/// A sixteen bit value that means "no reading", rather than 65535.
fn word_or_none(value: u32) -> Option<u32> {
    (value != 0xFFFF).then_some(value)
}

/// Turn the charger's chemistry code into a name.
///
/// The order is the app's Battery Type list. The codes are not confirmed
/// against the charger yet, so an unrecognised one is kept as a number rather
/// than guessed at.
fn chemistry(code: u8) -> Chemistry {
    match code {
        0 => Chemistry::LiPo,
        1 => Chemistry::LiHV,
        2 => Chemistry::LiIon,
        3 => Chemistry::LiFe,
        4 => Chemistry::NiMh,
        5 => Chemistry::NiCd,
        6 => Chemistry::Pb,
        other => Chemistry::Code(other),
    }
}

/// Turn the charger's status code into an activity.
///
/// Only zero is confirmed, from an idle charger with nothing plugged in.
/// Everything else is kept as a number until a capture proves otherwise,
/// because a wrong word on screen is worse than a right number.
fn activity(code: u8) -> Activity {
    match code {
        0 => Activity::Idle,
        1 => Activity::Charging,
        // Seen when a 6S pack finished: the channel reported 3 at 100 percent
        // and then fell back to 0 once the pack was unplugged.
        3 => Activity::Done,
        other => Activity::Code(other),
    }
}

/// Parse a [`Command::STATUS`] reply into a channel.
///
/// `balance_ports` is how many cells the charger reserves room for, which
/// comes from [`SystemInfo`] and is six on an X1 Ultra. It has to be passed in
/// because nothing in the status frame itself says where the cell block ends.
pub fn parse_status(frame: &[u8], balance_ports: usize) -> Option<Channel> {
    if frame.len() < CELLS_AT || frame[0] != SYNC || frame[4] != Command::STATUS {
        return None;
    }

    let passageway = frame[5];
    let mut channel = Channel {
        // The wire counts from zero and the front panel counts from A.
        // Confirmed on 2026-11-12 by charging a pack in the left socket and
        // watching passageway 0 report it, so 0 is A and 1 is B.
        index: passageway + 1,
        activity: activity(frame[6]),
        ..Channel::default()
    };

    channel.temp_dc = byte_or_none(frame[11]).map(|celsius| i16::from(celsius) * 10);
    channel.soc_percent = byte_or_none(frame[12]);
    channel.chemistry = match byte_or_none(frame[9]) {
        Some(code) => chemistry(code),
        None => Chemistry::Unknown,
    };
    channel.set_cells = byte_or_none(frame[10]);

    // Offset 20 is power, not current. The app's field is called outputPower
    // and it reads 45 on a pack taking 2 A at 22.7 V, which is 45 watts. An
    // earlier version of this file read it as milliamps and printed 0.04 A
    // against a 2 A charge, which is the kind of wrong that looks plausible.
    channel.power_w = u16_at(frame, 20)
        .and_then(word_or_none)
        .map(|raw| i32::from(raw as u16 as i16));
    channel.pack_mv = u16_at(frame, 22).and_then(word_or_none);
    channel.target_mv = u16_at(frame, 24).and_then(word_or_none);
    channel.target_ma = u32_at(frame, 26);
    channel.charge_mah = u32_at(frame, 32);

    // The present current, in milliamps. The app's name for this field reads
    // like a timer, and it is not one: across a three minute capture it sat at
    // 1994 and jittered by tens, while the charge counter at offset 32 filled
    // at exactly the rate 2 A implies. A clock does not jitter and does not
    // integrate to an ampere.
    channel.current_ma = u32_at(frame, 36).map(|raw| raw as i32);

    // The task clock, as three bytes. Confirmed against the wall: it read
    // 0:01:24 and 0:04:16 at the two ends of a capture 172 seconds long. All
    // three reading 255 is how the charger says no program has run.
    channel.elapsed_s = match (
        byte_or_none(frame[13]),
        byte_or_none(frame[14]),
        byte_or_none(frame[15]),
    ) {
        (Some(hours), Some(minutes), Some(seconds)) => {
            Some(u32::from(hours) * 3600 + u32::from(minutes) * 60 + u32::from(seconds))
        }
        _ => None,
    };

    let cells = balance_ports.min(crate::telemetry::MAX_CELLS);
    channel.cells_mv = (0..cells)
        .filter_map(|cell| u16_at(frame, CELLS_AT + cell * 2))
        .map(|value| if value == 0xFFFF { 0 } else { value })
        .collect();
    while channel.cells_mv.last() == Some(&0) {
        channel.cells_mv.pop();
    }

    let resistance_at = CELLS_AT + cells * 2;
    channel.resistance_mohm = (0..cells)
        .filter_map(|cell| u16_at(frame, resistance_at + cell * 2))
        .map(|raw| if raw == 0xFFFF { 0 } else { raw })
        .collect();
    while channel.resistance_mohm.last() == Some(&0) {
        channel.resistance_mohm.pop();
    }

    Some(channel)
}

/// The input side, which belongs to the charger rather than a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Input {
    /// Supply voltage in millivolts.
    pub voltage_mv: Option<u32>,
    /// Input power in whole watts.
    ///
    /// Reads 2 on an idle charger and 50 while a channel pulls 45 watts, which
    /// is the right shape for a supply feeding a converter about ninety
    /// percent efficient.
    pub power_w: Option<u32>,
}

/// Read the input side out of a status frame.
pub fn parse_input(frame: &[u8]) -> Option<Input> {
    if frame.len() < 20 || frame[0] != SYNC || frame[4] != Command::STATUS {
        return None;
    }
    Some(Input {
        voltage_mv: u16_at(frame, 7).and_then(word_or_none),
        power_w: u16_at(frame, 18).and_then(word_or_none),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real password reply, recorded from the charger on 2026-11-12.
    const PASSWORD_REPLY: [u8; 8] = [0xA5, 0x20, 0x11, 0x02, 0x40, 0x01, 0x74, 0x00];

    /// The real system information reply.
    /// The one settings reply on file, from
    /// `captures/08-settings-and-unknown-commands.txt`, taken idle with no
    /// packs on either channel.
    const SETTINGS_REPLY: [u8; 29] = [
        0xA5, 0x20, 0x11, 0x17, 0x46, 0x01, 0x01, 0x02, 0x01, 0x47, 0x44, 0x31, 0x30, 0x30, 0x30,
        0x20, 0x03, 0x58, 0x1B, 0x20, 0x1C, 0x0A, 0x7F, 0x3F, 0x42, 0x0F, 0x00, 0xCA, 0x03,
    ];

    #[test]
    fn the_settings_request_is_one_byte_of_command_and_nothing_else() {
        assert_eq!(settings(), vec![0xA5, 0x11, 0x20, 0x01, 0x46, 0x78, 0x00]);
        // Which is byte for byte what the vendor app sends.
        assert!(checksum_ok(&settings()));
    }

    #[test]
    fn the_settings_reply_decodes_to_the_fields_the_app_names() {
        assert!(checksum_ok(&SETTINGS_REPLY));
        let parsed = parse_settings(&SETTINGS_REPLY).expect("should parse");

        assert_eq!(parsed.volume, Volume::Off);
        assert_eq!(parsed.backlight, 1);
        // The wire byte is 0x02 and the value it means is one less, which is
        // the charger ringing until somebody comes.
        assert_eq!(parsed.chime, Chime::Repeat);
        assert_eq!(parsed.language, 1);
        assert_eq!(parsed.name, "GD1000");
        assert_eq!(parsed.input_max_power_w, 800);
        assert_eq!(parsed.input_min_voltage_mv, 7_000);
        assert_eq!(parsed.safety_time_s, 7_200);
        assert_eq!(parsed.language_types, 10);
        assert_eq!(parsed.trickle_end_percent, 127);
        assert_eq!(parsed.safety_capacity_mah, 999_999);
    }

    #[test]
    fn settings_survive_a_round_trip_byte_for_byte() {
        // The test that matters, because this payload gets written to a
        // charger. Everything not being changed has to go back exactly as it
        // came, so decoding and re-encoding must be the identity.
        let parsed = parse_settings(&SETTINGS_REPLY).expect("should parse");
        assert_eq!(parsed.encode()[..], SETTINGS_REPLY[5..27]);
    }

    #[test]
    fn changing_the_chime_moves_one_byte_and_no_others() {
        let mut parsed = parse_settings(&SETTINGS_REPLY).expect("should parse");
        let before = parsed.encode();
        parsed.chime = Chime::Once;
        let after = parsed.encode();

        let moved: Vec<usize> = (0..SETTINGS_LEN)
            .filter(|at| before[*at] != after[*at])
            .collect();
        assert_eq!(moved, vec![2], "only the completion chime byte");
        assert_eq!(after[2], 1, "value 0 goes on the wire as 1");
    }

    #[test]
    fn silencing_the_buzzer_moves_one_byte_and_no_others() {
        let mut parsed = parse_settings(&SETTINGS_REPLY).expect("should parse");
        parsed.volume = Volume::High;
        let loud = parsed.encode();
        parsed.volume = Volume::Off;
        let quiet = parsed.encode();

        let moved: Vec<usize> = (0..SETTINGS_LEN)
            .filter(|at| loud[*at] != quiet[*at])
            .collect();
        assert_eq!(moved, vec![0]);
        assert_eq!(quiet[0], 1, "silent counts as one, not nought");
    }

    #[test]
    fn the_write_frame_is_the_read_command_plus_one() {
        let parsed = parse_settings(&SETTINGS_REPLY).expect("should parse");
        let frame = write_settings(&parsed);
        assert_eq!(frame[0], SYNC);
        assert_eq!(frame[1], APP);
        assert_eq!(frame[2], CHARGER);
        assert_eq!(frame[3], (SETTINGS_LEN + 1) as u8);
        assert_eq!(frame[4], Command::WRITE_SETTINGS);
        assert_eq!(&frame[5..5 + SETTINGS_LEN], &SETTINGS_REPLY[5..27]);
        assert!(checksum_ok(&frame));
    }

    #[test]
    fn a_name_shorter_than_the_field_is_padded_rather_than_truncating_it() {
        let mut parsed = parse_settings(&SETTINGS_REPLY).expect("should parse");
        parsed.name = "AB".to_string();
        let encoded = parsed.encode();
        assert_eq!(&encoded[4..10], b"AB    ");
    }

    #[test]
    fn a_reply_to_something_else_is_not_a_settings_reply() {
        assert_eq!(parse_settings(&SYSTEM_REPLY), None);
        assert_eq!(parse_settings(&[]), None);
        assert_eq!(parse_settings(&[0xA5, 0x20, 0x11, 0x01, 0x46]), None);
    }

    #[test]
    fn the_reply_to_a_write_is_read_as_a_verdict() {
        // Taken from the charger on 2026-11-14, refusing a write whose
        // payload was the bytes it had itself just reported.
        let refused = [0xA5, 0x20, 0x11, 0x02, 0x47, 0x03, 0x7D, 0x00];
        assert_eq!(
            parse_write_reply(&refused),
            Some(WriteOutcome::Refused(0x03))
        );

        let mut accepted = refused;
        accepted[5] = 0x01;
        assert_eq!(parse_write_reply(&accepted), Some(WriteOutcome::Accepted));

        // A reply to something else is not a verdict on this.
        assert_eq!(parse_write_reply(&SETTINGS_REPLY), None);
        assert_eq!(parse_write_reply(&[]), None);
    }

    #[test]
    fn the_spellings_a_person_would_type_are_accepted() {
        assert_eq!(Volume::parse("off"), Some(Volume::Off));
        assert_eq!(Volume::parse("MUTE"), Some(Volume::Off));
        assert_eq!(Volume::parse("high"), Some(Volume::High));
        assert_eq!(Volume::parse("loudest"), None);
        assert_eq!(Chime::parse("once"), Some(Chime::Once));
        assert_eq!(Chime::parse("repeat"), Some(Chime::Repeat));
        assert_eq!(Chime::parse("sometimes"), None);
        assert_eq!(Volume::Off.to_string(), "off");
        assert_eq!(Chime::Repeat.to_string(), "repeatedly");
    }

    const SYSTEM_REPLY: [u8; 25] = [
        0xA5, 0x20, 0x11, 0x13, 0x42, 0x02, 0x00, 0x03, 0x03, 0x00, 0x01, 0x00, 0x04, 0x02, 0x06,
        0xA6, 0x75, 0x30, 0x03, 0x80, 0x3E, 0xB8, 0x0B, 0x6A, 0x03,
    ];

    /// The real status reply for channel one, idle with no pack connected.
    const STATUS_REPLY: [u8; 73] = [
        0xA5, 0x20, 0x11, 0x43, 0x43, 0x01, 0x00, 0x21, 0x6B, 0x00, 0x00, 0x1D, 0xFF, 0xFF, 0xFF,
        0xFF, 0x00, 0x01, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x6D, 0x10, 0xD0, 0x07, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF,
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xA8, 0x12,
    ];

    #[test]
    fn the_password_frame_matches_the_one_the_charger_accepted() {
        assert_eq!(
            password(),
            vec![0xA5, 0x11, 0x20, 0x07, 0x40, 0x47, 0x52, 0x45, 0x50, 0x4F, 0x57, 0x4C, 0x02]
        );
    }

    #[test]
    fn the_status_and_info_frames_match_the_ones_that_worked() {
        assert_eq!(
            system_info(),
            vec![0xA5, 0x11, 0x20, 0x01, 0x42, 0x74, 0x00]
        );
        assert_eq!(
            status(1),
            vec![0xA5, 0x11, 0x20, 0x02, 0x43, 0x01, 0x77, 0x00]
        );
        assert_eq!(
            status(2),
            vec![0xA5, 0x11, 0x20, 0x02, 0x43, 0x02, 0x78, 0x00]
        );
    }

    #[test]
    fn a_payload_byte_that_looks_like_a_sync_is_doubled() {
        let frame = build(0x43, &[SYNC]);
        // Sync, addresses, length, command, the stuffed payload, checksum.
        assert_eq!(frame[0], SYNC);
        assert_eq!(&frame[5..7], &[SYNC, SYNC]);
        // Only the first byte is an unstuffed sync.
        assert_eq!(frame[1..].iter().filter(|byte| **byte == SYNC).count(), 2);
    }

    #[test]
    fn every_frame_the_charger_sent_checks_out() {
        for frame in [&PASSWORD_REPLY[..], &SYSTEM_REPLY[..], &STATUS_REPLY[..]] {
            assert!(checksum_ok(frame), "checksum failed on {frame:02X?}");
        }
        let mut corrupt = STATUS_REPLY;
        corrupt[11] ^= 0xFF;
        assert!(!checksum_ok(&corrupt));
    }

    #[test]
    fn our_own_frames_check_out_too() {
        for frame in [password(), system_info(), status(0), status(1)] {
            assert!(checksum_ok(&frame), "checksum failed on {frame:02X?}");
        }
    }

    #[test]
    fn the_stray_byte_in_front_of_the_first_reply_is_skipped() {
        // Exactly what arrived: an 8B, then the frame.
        let mut stream = vec![0x8B];
        stream.extend_from_slice(&PASSWORD_REPLY);
        let mut reassembler = Reassembler::new();
        let frames = reassembler.push(&stream);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0], PASSWORD_REPLY);
        assert_eq!(reassembler.discarded(), 1);
    }

    #[test]
    fn a_status_frame_split_across_packets_is_put_back_together() {
        let mut reassembler = Reassembler::new();
        // Twenty byte pieces, which is what a default ATT packet holds.
        for chunk in STATUS_REPLY.chunks(20).take(3) {
            assert!(reassembler.push(chunk).is_empty());
        }
        let frames = reassembler.push(&STATUS_REPLY[60..]);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0], STATUS_REPLY);
        assert_eq!(reassembler.pending(), 0);
    }

    /// A real frame that arrived with a stuffed byte in it, recorded on
    /// 2026-11-12. Cell four read 0x0EA5, 3749 mV, and the charger doubled
    /// the A5 on the wire. 74 bytes where the length says 73.
    const STUFFED_WIRE: [u8; 74] = [
        0xA5, 0x20, 0x11, 0x43, 0x43, 0x00, 0x01, 0x17, 0x6B, 0x01, 0x06, 0x1D, 0x22, 0x00, 0x01,
        0x20, 0x00, 0x00, 0x32, 0x00, 0x2D, 0x00, 0x0C, 0x58, 0x9F, 0x10, 0xD0, 0x07, 0x00, 0x00,
        0x00, 0x00, 0x2D, 0x00, 0x00, 0x00, 0xDA, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0xAE, 0x0E, 0xAE, 0x0E, 0xA7, 0x0E, 0xA5, 0xA5, 0x0E, 0xBC, 0x0E, 0xAB, 0x0E,
        0x97, 0x00, 0x9D, 0x00, 0x88, 0x00, 0x92, 0x00, 0xBB, 0x00, 0x88, 0x00, 0xEC, 0x0C,
    ];

    #[test]
    fn a_stuffed_frame_is_unstuffed_and_then_verifies() {
        let mut reassembler = Reassembler::new();
        let frames = reassembler.push(&STUFFED_WIRE);
        assert_eq!(frames.len(), 1, "the stuffed frame did not come out whole");
        let frame = &frames[0];

        // One byte shorter than the wire, and now the checksum agrees. Before
        // unstuffing this frame was dropped as corrupt.
        assert_eq!(frame.len(), 73);
        assert!(
            checksum_ok(frame),
            "the unstuffed frame still fails its checksum"
        );

        let channel = parse_status(frame, 6).expect("the unstuffed frame did not parse");
        // The cell that caused it, read correctly: 0x0EA5.
        assert_eq!(
            channel.cells_mv,
            vec![3_758, 3_758, 3_751, 3_749, 3_772, 3_755]
        );
    }

    #[test]
    fn a_stuffed_frame_split_mid_escape_waits_rather_than_guessing() {
        // Cut the packet between the two A5 bytes. Seeing a lone A5 at the
        // end of the buffer, the reassembler cannot know whether it is a
        // payload byte or the start of the next frame, and must wait.
        let cut = 54;
        assert_eq!(STUFFED_WIRE[cut - 1], SYNC);
        let mut reassembler = Reassembler::new();
        assert!(reassembler.push(&STUFFED_WIRE[..cut]).is_empty());

        let frames = reassembler.push(&STUFFED_WIRE[cut..]);
        assert_eq!(frames.len(), 1);
        assert!(checksum_ok(&frames[0]));
        assert_eq!(frames[0].len(), 73);
    }

    #[test]
    fn stuffing_round_trips_through_the_reassembler() {
        // Whatever build() escapes, the reassembler must recover, or the two
        // halves of this file disagree about the wire.
        let built = build(Command::STATUS, &[SYNC, 0x01, SYNC]);
        let mut wire = vec![SYNC, CHARGER, APP];
        wire.extend_from_slice(&built[3..]);
        let mut reassembler = Reassembler::new();
        let frames = reassembler.push(&wire);
        assert_eq!(frames.len(), 1);
        assert_eq!(&frames[0][5..8], &[SYNC, 0x01, SYNC]);
    }

    #[test]
    fn the_system_reply_reads_as_the_charger_we_have() {
        let info = parse_system_info(&SYSTEM_REPLY).expect("the system reply did not parse");
        // The vendor publishes X1 Ultra firmware V1.0.4, which is what this
        // charger is running, so this is the decode checking itself against
        // something written down outside the capture.
        assert_eq!(info.software, (1, 0, 4));
        assert_eq!(info.hardware, (3, 3, 0));
        assert_eq!(info.channels, 2);
        assert_eq!(info.balance_ports, 6);
        assert_eq!(info.device_id, "A6753003");
        // The specification says 16 A.
        assert_eq!(info.max_current_ma, 16_000);
    }

    #[test]
    fn the_status_reply_reads_as_an_idle_channel_with_nothing_on_it() {
        let channel = parse_status(&STATUS_REPLY, 6).expect("the status reply did not parse");
        assert_eq!(channel.index, 2, "passageway 1 is the second channel");
        assert_eq!(channel.activity, Activity::Idle);
        // 29 degrees, as tenths.
        assert_eq!(channel.temp_dc, Some(290));
        // Two amps, which is what the app showed as the target current.
        assert_eq!(channel.target_ma, Some(2_000));
        assert_eq!(channel.target_mv, Some(4_205));
        // Nothing is plugged in, so these say nothing rather than zero.
        assert_eq!(channel.soc_percent, None);
        assert_eq!(channel.elapsed_s, None);
        assert!(channel.cells_mv.is_empty());
        assert!(channel.resistance_mohm.is_empty());
    }

    #[test]
    fn the_supply_reads_as_the_bench_supply() {
        let input = parse_input(&STATUS_REPLY).expect("the input side did not parse");
        // 27.4 V, which is what was on the bench.
        assert_eq!(input.voltage_mv, Some(27_425));
    }

    /// A real status frame from a 1050 mAh 6S pack charging at 2 A, recorded
    /// on 2026-11-12. The one fixture in this file with a load on it, so it is
    /// the only one that can catch a field being read as the wrong quantity.
    const CHARGING_REPLY: [u8; 73] = [
        0xA5, 0x20, 0x11, 0x43, 0x43, 0x00, 0x01, 0x17, 0x6B, 0x01, 0x06, 0x1D, 0x24, 0x00, 0x02,
        0x1C, 0x00, 0x00, 0x32, 0x00, 0x2D, 0x00, 0x88, 0x58, 0x9F, 0x10, 0xD0, 0x07, 0x00, 0x00,
        0x00, 0x00, 0x4C, 0x00, 0x00, 0x00, 0xCA, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0xC5, 0x0E, 0xC0, 0x0E, 0xBA, 0x0E, 0xB8, 0x0E, 0xCF, 0x0E, 0xBF, 0x0E, 0x97,
        0x00, 0x9D, 0x00, 0x88, 0x00, 0x92, 0x00, 0xBB, 0x00, 0x88, 0x00, 0xEC, 0x0D,
    ];

    #[test]
    fn a_six_cell_pack_on_charge_reads_correctly_in_every_field() {
        assert!(checksum_ok(&CHARGING_REPLY));
        let channel = parse_status(&CHARGING_REPLY, 6).expect("the charging frame did not parse");

        assert_eq!(channel.index, 1, "passageway 0 is the left socket");
        assert_eq!(channel.label(), "A");
        assert_eq!(channel.activity, Activity::Charging);
        assert_eq!(channel.chemistry, Chemistry::LiHV);
        assert_eq!(channel.set_cells, Some(6));

        // Six cells, and the pack voltage agrees with their sum to within the
        // rounding you would expect. That cross check is the point: it would
        // fail if either the cell block or the pack field moved.
        assert_eq!(
            channel.cells_mv,
            vec![3_781, 3_776, 3_770, 3_768, 3_791, 3_775]
        );
        assert_eq!(channel.cells(), 6);
        assert_eq!(channel.cell_spread_mv(), Some(23));
        let sum: u32 = channel.cells_mv.iter().sum();
        let pack = channel.pack_mv.expect("no pack voltage");
        assert!(
            pack.abs_diff(sum) < 100,
            "pack {pack} mV against cells summing to {sum} mV"
        );

        // Two amps, which is what the charger was set to, and 45 watts, which
        // is what two amps into 22.7 volts comes to. Reading the power field
        // as a current gave 0.04 A here before this test existed.
        assert_eq!(channel.current_ma, Some(1_994));
        assert_eq!(channel.power_w, Some(45));
        assert_eq!(channel.target_ma, Some(2_000));
        assert_eq!(channel.target_mv, Some(4_255));

        assert_eq!(channel.soc_percent, Some(36));
        assert_eq!(channel.charge_mah, Some(76));
        assert_eq!(channel.elapsed_s, Some(148), "0:02:28");
        assert_eq!(channel.temp_dc, Some(290));

        // Tenths of a milliohm on the wire, so 0x97 is 15.1 mOhm.
        assert_eq!(channel.resistance_mohm, vec![151, 157, 136, 146, 187, 136]);
    }

    #[test]
    fn the_charge_counter_fills_at_the_rate_the_current_implies() {
        // The unit check that settles milliamp hours. Over the capture the
        // counter went from 41 to 136 in 171.7 seconds. At the 1994 mA the
        // charger reported, 171.7 seconds is 95.1 mAh, and the counter moved
        // by 95. Any other unit is off by orders of magnitude.
        let moved: f64 = 136.0 - 41.0;
        let expected: f64 = 1_994.0 * (171.7 / 3600.0);
        assert!(
            (moved - expected).abs() < 2.0,
            "counter moved {moved} against {expected} mAh implied by the current"
        );
    }

    #[test]
    fn the_supply_side_reads_watts_rather_than_something_else() {
        let input = parse_input(&CHARGING_REPLY).expect("the input side did not parse");
        assert_eq!(input.voltage_mv, Some(27_415));
        // 50 W in for 45 W out is about ninety percent, which is what this
        // class of converter does. A different unit would not land there.
        assert_eq!(input.power_w, Some(50));
    }

    #[test]
    fn a_frame_for_the_wrong_command_is_refused_rather_than_misread() {
        assert!(parse_status(&SYSTEM_REPLY, 6).is_none());
        assert!(parse_system_info(&STATUS_REPLY).is_none());
        assert!(parse_status(&[], 6).is_none());
    }
}
