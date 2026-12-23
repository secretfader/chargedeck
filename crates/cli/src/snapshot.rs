//! One sampling pass, and the JSON a desktop widget reads.
//!
//! The widget cannot do any of this itself. A WidgetKit extension is woken to
//! draw and then put away again, so it can neither hold a Bluetooth link nor
//! wait the second or so a charger takes to answer. Something long lived has
//! to own the radio and leave the answer somewhere the widget can read it in
//! a few milliseconds. That is this file.
//!
//! # Why each pass disconnects
//!
//! The charger takes one Bluetooth connection at a time, so an agent that
//! held the link would lock the phone app out of its own charger for as long
//! as it ran. Sampling and then letting go costs a few seconds of connect
//! time per pass and gives the phone every gap in between. For a widget that
//! redraws about once a minute that is a trade worth making, and it fails in
//! the right direction: the worst case is a slightly stale reading rather
//! than an app that cannot connect.
//!
//! # Why the file is replaced rather than written in place
//!
//! The widget may read at any moment, including halfway through a write. A
//! half written JSON file is a parse error, and a parse error in a widget is
//! a blank rectangle on the desktop. Writing a temporary file and renaming it
//! over the old one makes the swap atomic, so a reader sees either the
//! previous sample or the next one and never a torn one.

use std::time::{Duration, Instant};

use chargedeck_ble::Link;
use chargedeck_x1::ovonic::{self, Reassembler, SystemInfo};
use chargedeck_x1::telemetry::{Channel, MAX_CELLS};

use crate::args::Options;
use crate::stamp;

/// How long to wait for each handshake frame to be answered.
const HANDSHAKE_WAIT: Duration = Duration::from_millis(900);

/// How long to wait for a status reply before giving up on that channel.
const STATUS_WAIT: Duration = Duration::from_millis(900);

/// Everything one pass learned.
#[derive(Debug, Clone, Default)]
pub struct Sample {
    /// What the charger calls itself.
    pub device: Option<String>,
    /// What it said about itself.
    pub info: Option<SystemInfo>,
    /// The supply side.
    pub input: Option<ovonic::Input>,
    /// One entry per channel that answered.
    pub channels: Vec<Channel>,
}

/// A charger that is connected and has been through the handshake.
///
/// Worth holding open. The charger announces every connect and disconnect on
/// its own screen, so an agent that reconnects once a minute makes the thing
/// on the bench flash Bluetooth messages all day. Keeping the link lets the
/// polling cost nothing visible.
#[derive(Debug)]
pub struct Session {
    link: chargedeck_ble::HostLink,
    write_to: chargedeck_ble::Uuid,
    reassembler: Reassembler,
    /// What the charger said about itself during the handshake.
    pub info: Option<SystemInfo>,
    /// What it calls itself.
    pub device: Option<String>,
}

impl Session {
    /// Connect, subscribe, and do the password and information exchange.
    pub async fn open(options: &Options) -> Result<Self, String> {
        let mut link = crate::radio(options).await?;
        link.connect().await.map_err(|error| error.to_string())?;
        // The module forwards only writes that go without a response.
        link.force_no_response(true);

        match Self::handshake(link).await {
            Ok(session) => Ok(session),
            Err(failed) => {
                let (mut link, error) = *failed;
                // Let go whatever happened, so a failed handshake does not
                // leave the phone app locked out until this process exits.
                link.disconnect().await.ok();
                Err(error)
            }
        }
    }

    /// The part after connecting, which hands the link back when it fails.
    ///
    /// Boxed because the link is large and every caller would otherwise carry
    /// room for it in the ordinary case where nothing went wrong.
    async fn handshake(
        mut link: chargedeck_ble::HostLink,
    ) -> Result<Self, Box<(chargedeck_ble::HostLink, String)>> {
        let device = link.name().await;
        if let Err(error) = link.subscribe_all().await {
            return Err(Box::new((link, error.to_string())));
        }
        let write_to = match chargedeck_ble::capture::parse_uuid("FFF2") {
            Ok(uuid) => uuid,
            Err(error) => return Err(Box::new((link, error))),
        };

        let mut session = Session {
            link,
            write_to,
            reassembler: Reassembler::new(),
            info: None,
            device,
        };

        let mut scratch = Sample::default();
        for frame in [ovonic::password(), ovonic::system_info()] {
            if let Err(error) = session.link.write(&session.write_to, &frame).await {
                return Err(Box::new((session.link, error.to_string())));
            }
            if let Err(error) = session.drain(&mut scratch, HANDSHAKE_WAIT).await {
                return Err(Box::new((session.link, error)));
            }
        }
        session.info = scratch.info;
        Ok(session)
    }

    /// Ask every channel for its status, once.
    pub async fn poll(&mut self) -> Result<Sample, String> {
        let mut sample = Sample {
            device: self.device.clone(),
            info: self.info.clone(),
            ..Sample::default()
        };
        let channels = self.info.as_ref().map_or(2, |info| info.channels).max(1);
        for channel in 0..channels {
            let frame = ovonic::status(channel);
            self.link
                .write(&self.write_to, &frame)
                .await
                .map_err(|error| error.to_string())?;
            self.drain(&mut sample, STATUS_WAIT).await?;
        }
        if sample.channels.is_empty() {
            return Err("the charger answered the handshake but reported no channels".to_string());
        }
        Ok(sample)
    }

    /// Send one frame and collect whatever comes back.
    ///
    /// For the commands that have no decoder yet, where the useful output is
    /// the bytes themselves. Keeps the handshake and the reassembly that
    /// `poke` would otherwise have to repeat, and drops frames whose
    /// checksum does not agree so that a half received reply is never
    /// presented as a reading.
    pub async fn ask(&mut self, frame: &[u8], budget: Duration) -> Result<Vec<Vec<u8>>, String> {
        self.link
            .write(&self.write_to, frame)
            .await
            .map_err(|error| error.to_string())?;

        let mut replies = Vec::new();
        let until = Instant::now() + budget;
        while Instant::now() < until {
            let left = until.saturating_duration_since(Instant::now());
            match self.link.next(left).await {
                Ok(Some(notification)) => {
                    for frame in self.reassembler.push(&notification.value) {
                        if ovonic::checksum_ok(&frame) {
                            replies.push(frame);
                        }
                    }
                }
                Ok(None) => break,
                Err(error) => return Err(error.to_string()),
            }
        }
        Ok(replies)
    }

    /// Whether the link is still up.
    pub async fn connected(&self) -> bool {
        self.link.connected().await
    }

    /// Let the charger go.
    pub async fn close(mut self) {
        self.link.disconnect().await.ok();
    }

    /// Read notifications until the charger goes quiet or the budget is out.
    async fn drain(&mut self, sample: &mut Sample, budget: Duration) -> Result<(), String> {
        let until = Instant::now() + budget;
        while Instant::now() < until {
            let left = until.saturating_duration_since(Instant::now());
            match self.link.next(left).await {
                Ok(Some(notification)) => {
                    for frame in self.reassembler.push(&notification.value) {
                        if !ovonic::checksum_ok(&frame) {
                            continue;
                        }
                        if let Some(info) = ovonic::parse_system_info(&frame) {
                            sample.info = Some(info);
                            continue;
                        }
                        let ports = sample
                            .info
                            .as_ref()
                            .or(self.info.as_ref())
                            .map_or(MAX_CELLS, |info| usize::from(info.balance_ports));
                        if let Some(channel) =
                            ovonic::parse_status(&frame, ports.clamp(1, MAX_CELLS))
                        {
                            if let Some(input) = ovonic::parse_input(&frame) {
                                sample.input = Some(input);
                            }
                            // A later reading of a channel replaces an earlier
                            // one rather than appending, so a pass that hears
                            // twice does not report four channels.
                            match sample
                                .channels
                                .iter_mut()
                                .find(|existing| existing.index == channel.index)
                            {
                                Some(existing) => *existing = channel,
                                None => sample.channels.push(channel),
                            }
                        }
                    }
                }
                Ok(None) => return Ok(()),
                Err(error) => return Err(error.to_string()),
            }
        }
        Ok(())
    }
}

/// Take one reading from the charger, then let go of it.
pub async fn sample(options: &Options) -> Result<Sample, String> {
    let mut session = Session::open(options).await?;
    let outcome = session.poll().await;
    session.close().await;
    outcome
}

/// What the record adds to a channel that is being read right now.
///
/// The decoder cannot know any of this. Which pack is on the clamps and how
/// much longer it has both come from months of past runs, so they are
/// computed next to the record and handed in here rather than being faked
/// anywhere closer to the radio.
#[derive(Debug, Clone, Default)]
pub struct Live {
    /// Which channel this is about.
    pub channel: u8,
    /// The identifier of the pack believed to be on it.
    pub pack: Option<String>,
    /// What the owner calls that pack.
    pub pack_name: Option<String>,
    /// The run in progress.
    pub session: Option<String>,
    /// Seconds remaining, where anything can be said.
    pub eta_s: Option<u32>,
    /// Where that estimate came from, in words.
    pub eta_basis: Option<String>,
    /// Whether the estimate rests on past runs rather than on a guess.
    pub eta_measured: bool,
}

/// Render a sample as the JSON the widget reads.
///
/// Absent readings are `null` rather than zero, all the way through. A
/// charger with no pack on a channel reports no cell count and no percentage,
/// and a widget drawing those as zero would show an empty pack sitting at
/// nought percent, which is a different and alarming claim.
pub fn to_json(sample: &Sample, error: Option<&str>, live: &[Live]) -> String {
    let channels: Vec<serde_json::Value> = sample
        .channels
        .iter()
        .map(|channel| {
            let extra = live.iter().find(|entry| entry.channel == channel.index);
            serde_json::json!({
                "label": channel.label(),
                "index": channel.index,
                "activity": channel.activity.to_string(),
                "chemistry": channel.chemistry.to_string(),
                "pack_mv": channel.pack_mv,
                "current_ma": channel.current_ma,
                "power_w": channel.power_w,
                "soc_percent": channel.soc_percent,
                "charge_mah": channel.charge_mah,
                "elapsed_s": channel.elapsed_s,
                "temp_dc": channel.temp_dc,
                "set_cells": channel.set_cells,
                "cells": channel.cells(),
                "cells_mv": channel.cells_mv,
                "spread_mv": channel.cell_spread_mv(),
                "resistance_tenths_mohm": channel.resistance_mohm,
                "target_mv": channel.target_mv,
                "target_ma": channel.target_ma,
                "busy": channel.activity != chargedeck_x1::Activity::Idle
                    && channel.activity != chargedeck_x1::Activity::Unknown,
                "pack": extra.and_then(|entry| entry.pack.clone()),
                "pack_name": extra.and_then(|entry| entry.pack_name.clone()),
                "session": extra.and_then(|entry| entry.session.clone()),
                "eta_s": extra.and_then(|entry| entry.eta_s),
                "eta_basis": extra.and_then(|entry| entry.eta_basis.clone()),
                "eta_measured": extra.is_some_and(|entry| entry.eta_measured),
            })
        })
        .collect();

    let device = sample.info.as_ref().map(|info| {
        serde_json::json!({
            "firmware": format!("{}.{}.{}", info.software.0, info.software.1, info.software.2),
            "hardware": format!("{}.{}.{}", info.hardware.0, info.hardware.1, info.hardware.2),
            "id": info.device_id,
            "channels": info.channels,
            "balance_ports": info.balance_ports,
            "max_current_ma": info.max_current_ma,
        })
    });

    serde_json::json!({
        "schema": 1,
        "updated": stamp::now(),
        "ok": error.is_none(),
        "error": error,
        "name": sample.device,
        "device": device,
        "input": sample.input.map(|input| serde_json::json!({
            "voltage_mv": input.voltage_mv,
            "power_w": input.power_w,
        })),
        "channels": channels,
    })
    .to_string()
}

/// Replace a file with new contents, atomically.
///
/// The rename is the point. A widget reading halfway through a plain write
/// gets a truncated file, and a parse error in a widget is a blank rectangle
/// rather than a visible complaint.
pub fn write_atomically(path: &str, contents: &str) -> Result<(), String> {
    let temporary = format!("{path}.new");
    if let Some(parent) = std::path::Path::new(path).parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("could not make {}: {error}", parent.display()))?;
        }
    }
    std::fs::write(&temporary, contents)
        .map_err(|error| format!("could not write {temporary}: {error}"))?;
    std::fs::rename(&temporary, path)
        .map_err(|error| format!("could not replace {path}: {error}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chargedeck_x1::telemetry::{Activity, Chemistry};

    fn charging() -> Sample {
        Sample {
            device: Some("X1 Ultra Ae263".to_string()),
            info: Some(SystemInfo {
                hardware: (3, 3, 0),
                software: (1, 0, 4),
                channels: 2,
                balance_ports: 6,
                device_id: "A6753003".to_string(),
                max_current_ma: 16_000,
                limit_raw: 3_000,
            }),
            input: Some(ovonic::Input {
                voltage_mv: Some(27_415),
                power_w: Some(52),
            }),
            channels: vec![
                Channel {
                    index: 1,
                    activity: Activity::Charging,
                    chemistry: Chemistry::LiHV,
                    pack_mv: Some(23_091),
                    current_ma: Some(2_031),
                    power_w: Some(46),
                    soc_percent: Some(46),
                    cells_mv: vec![3_851, 3_850, 3_844, 3_842, 3_858, 3_843],
                    set_cells: Some(6),
                    elapsed_s: Some(416),
                    charge_mah: Some(220),
                    ..Channel::default()
                },
                Channel {
                    index: 2,
                    activity: Activity::Idle,
                    ..Channel::default()
                },
            ],
        }
    }

    #[test]
    fn the_json_carries_what_a_widget_needs_to_draw() {
        let text = to_json(&charging(), None, &[]);
        let value: serde_json::Value = serde_json::from_str(&text).expect("not valid JSON");
        assert_eq!(value["ok"], true);
        assert_eq!(value["device"]["firmware"], "1.0.4");
        assert_eq!(value["input"]["voltage_mv"], 27_415);

        let first = &value["channels"][0];
        assert_eq!(first["label"], "A");
        assert_eq!(first["activity"], "charging");
        assert_eq!(first["soc_percent"], 46);
        assert_eq!(first["spread_mv"], 16);
        assert_eq!(first["cells"], 6);
        assert_eq!(first["busy"], true);
        assert_eq!(value["channels"][1]["busy"], false);
    }

    #[test]
    fn an_absent_reading_is_null_rather_than_zero() {
        let text = to_json(&charging(), None, &[]);
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        // The idle channel has no pack, so it has no percentage. Drawing that
        // as nought percent would claim a flat pack that is not there.
        assert!(value["channels"][1]["soc_percent"].is_null());
        assert!(value["channels"][1]["pack_mv"].is_null());
        assert!(value["channels"][1]["spread_mv"].is_null());
    }

    #[test]
    fn a_failed_pass_still_produces_readable_json() {
        let text = to_json(&Sample::default(), Some("no charger answered"), &[]);
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["ok"], false);
        assert_eq!(value["error"], "no charger answered");
        assert!(value["channels"].as_array().unwrap().is_empty());
        // Still stamped, so the widget can say how old the bad news is.
        assert!(value["updated"].as_str().unwrap().ends_with('Z'));
    }

    #[test]
    fn writing_replaces_the_file_and_leaves_no_temporary_behind() {
        let dir = std::env::temp_dir().join(format!("chargedeck-test-{}", std::process::id()));
        let path = dir.join("state.json");
        let name = path.to_string_lossy().to_string();

        write_atomically(&name, "{\"first\":true}").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"first\":true}");
        write_atomically(&name, "{\"second\":true}").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"second\":true}");
        assert!(!dir.join("state.json.new").exists());

        std::fs::remove_dir_all(&dir).ok();
    }
}
