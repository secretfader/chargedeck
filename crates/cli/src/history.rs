//! Joining the radio to the record.
//!
//! Two small jobs. Turning a decoded channel into the plain [`Reading`] the
//! history crate wants, which is where the wire format stops and the
//! long term record begins. And printing what the record holds, for the
//! commands that exist so none of this is locked inside a widget.

use std::path::{Path, PathBuf};

use chargedeck_history::{Ledger, PackHealth, Reading, RunState, Session};
use chargedeck_x1::telemetry::{Activity, Channel};

use crate::stamp;

/// The App Group the agent and the widget share.
///
/// Spelled out here as well as in the Swift side because the two processes
/// have to agree and there is nowhere they could both read it from. If one
/// changes, the other has to change with it, and the symptom is a widget
/// that never sees a reading.
const GROUP: &str = "9V73723QAP.com.secretfader.chargedeck";

/// Where the Raspberry Pi service keeps its state file.
///
/// `packaging/pi/chargedeck.service` names the same path.
const SERVICE_STATE: &str = "/var/lib/chargedeck/state.json";

/// Where the installed agent keeps its state file.
///
/// Used by the commands that read the record from a terminal, so that
/// `chargedeck packs` answers about the charger on the bench rather than
/// about an empty directory next to wherever the shell happens to be. Looks
/// for the Mac app's container, then for the Raspberry Pi service, and falls
/// back to the working directory when neither has ever run.
pub fn default_state_file() -> String {
    let shared = std::env::var("HOME").map(|home| {
        Path::new(&home)
            .join("Library/Group Containers")
            .join(GROUP)
            .join("state.json")
    });
    match shared {
        Ok(path) if path.parent().is_some_and(Path::exists) => path.to_string_lossy().into_owned(),
        _ if Path::new(SERVICE_STATE).parent().is_some_and(Path::exists) => {
            SERVICE_STATE.to_string()
        }
        _ => "state.json".to_string(),
    }
}

/// Where the record lives, given where the widget's state file lives.
///
/// Beside it, in a `history` directory. Both have to sit inside the App Group
/// container for the widget to read them, and deriving one from the other
/// means there is one path to configure rather than two.
pub fn directory(state_file: &str, override_with: Option<&str>) -> PathBuf {
    if let Some(path) = override_with {
        return PathBuf::from(path);
    }
    Path::new(state_file)
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .join("history")
}

/// Where the computed figures are written, given the same.
pub fn metrics_file(state_file: &str) -> PathBuf {
    Path::new(state_file)
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .join("metrics.json")
}

/// A decoded channel, as the recorder wants it.
///
/// An unrecognised status code is carried across as such, with its number.
/// It used to be folded into "nothing is known", which ended whatever run
/// was going on: one undecoded byte midway through a charge split the charge
/// in two and marked the first half as interrupted. The recorder decides
/// now, and keeps the run alive while the charger's clock goes forwards.
pub fn reading(channel: &Channel, at: i64) -> Reading {
    Reading {
        at,
        channel: channel.index,
        state: match channel.activity {
            Activity::Idle => RunState::Idle,
            Activity::Charging => RunState::Charging,
            Activity::Discharging => RunState::Discharging,
            Activity::Balancing => RunState::Balancing,
            Activity::Storage => RunState::Storage,
            Activity::Done => RunState::Done,
            Activity::Fault => RunState::Fault,
            Activity::Code(code) => RunState::Unrecognised(code),
            Activity::Unknown => RunState::Unknown,
        },
        chemistry: channel.chemistry.to_string(),
        set_cells: channel.set_cells,
        cells: u8::try_from(channel.cells()).unwrap_or(0),
        pack_mv: channel.pack_mv,
        current_ma: channel.current_ma,
        charge_mah: channel.charge_mah,
        elapsed_s: channel.elapsed_s,
        soc_percent: channel.soc_percent,
        temp_dc: channel.temp_dc,
        spread_mv: channel.cell_spread_mv(),
        resistance_tenths_mohm: channel.resistance_mohm.clone(),
        target_ma: channel.target_ma,
        target_mv: channel.target_mv,
    }
}

/// The computed figures, as the JSON the health view reads.
pub fn metrics_json(ledger: &Ledger) -> Result<String, String> {
    let rollup = ledger.rollup();
    let mut value = serde_json::to_value(&rollup)
        .map_err(|error| format!("could not encode metrics: {error}"))?;
    if let Some(object) = value.as_object_mut() {
        object.insert("schema".to_string(), serde_json::json!(1));
        object.insert("updated".to_string(), serde_json::json!(stamp::now()));
    }
    Ok(value.to_string())
}

/// Print every pack and what is known about it.
pub fn show_packs(ledger: &Ledger) {
    let rollup = ledger.rollup();
    if rollup.packs.is_empty() {
        println!("No packs on record yet. Charge something and they will appear.");
        return;
    }

    for pack in &rollup.packs {
        println!();
        println!("{}  ({})", pack.name, pack.pack);
        println!("  {}", describe(pack));
        let charges = match pack.interrupted {
            0 => format!("{} charge(s)", pack.charges),
            stopped => format!("{} charge(s), {stopped} stopped early", pack.charges),
        };
        let cycles = pack
            .equivalent_cycles
            .map(|cycles| format!("{cycles:.1} full cycle(s)"))
            .unwrap_or_else(|| "cycles unknown".to_string());
        println!("  {charges}, {cycles}");

        if let Some(mah) = pack.average_charge_mah {
            let time = pack
                .median_charge_s
                .map(|seconds| format!(", typically {}", clock(seconds)))
                .unwrap_or_default();
            println!("  {mah} mAh returned on average{time}");
        }
        if let Some(capacity) = pack.capacity_mah {
            let against = match (pack.health_percent, pack.health_against_rating) {
                (Some(health), true) => format!(
                    " ({health}% of the {} mAh rating)",
                    pack.rated_mah.unwrap_or(0)
                ),
                (Some(health), false) => format!(" ({health}% of where this record began)"),
                (None, _) => String::new(),
            };
            println!("  holds about {capacity} mAh{against}");
        }
        if let (Some(now), Some(first)) = (pack.resistance_mohm, pack.resistance_first_mohm) {
            let direction = if now > first * 1.1 { ", rising" } else { "" };
            println!("  {now:.1} mohm a cell, from {first:.1}{direction}");
        }
        if let Some(spread) = pack.end_spread_mv {
            println!("  {spread} mV between cells at the end of the last charge");
        }
        if let Some(at) = pack.last_charge {
            println!("  last charged {}", stamp::rfc3339(at));
        }
    }
    println!();
}

/// Print the runs on record.
pub fn show_sessions(ledger: &Ledger, limit: usize, pack: Option<&str>) {
    let sessions: Vec<&Session> = match pack {
        Some(id) => ledger.sessions_for(id),
        None => ledger.sessions(),
    };
    if sessions.is_empty() {
        println!("No runs on record yet.");
        return;
    }

    println!(
        "{:<20} {:<3} {:<9} {:>6} {:>9} {:>8} {:>7}  pack",
        "when", "ch", "kind", "soc", "returned", "took", "mohm"
    );
    for session in sessions.iter().take(limit) {
        let soc = match (session.start_soc, session.end_soc) {
            (Some(from), Some(to)) => format!("{from}>{to}"),
            _ => "-".to_string(),
        };
        let resistance =
            chargedeck_history::metrics::mean_resistance(&session.end_resistance_tenths_mohm)
                .map(|value| format!("{value:.1}"))
                .unwrap_or_else(|| "-".to_string());
        println!(
            "{:<20} {:<3} {:<9} {:>6} {:>9} {:>8} {:>7}  {}{}",
            stamp::rfc3339(session.started),
            session.channel,
            session.kind.to_string(),
            soc,
            session
                .charge_mah
                .map(|mah| format!("{mah} mAh"))
                .unwrap_or_else(|| "-".to_string()),
            session
                .seconds()
                .map(clock)
                .unwrap_or_else(|| "-".to_string()),
            resistance,
            session.pack.as_deref().unwrap_or("unassigned"),
            match (session.ended.is_none(), session.finished()) {
                (true, _) => "  (running)",
                (false, false) => "  (stopped early)",
                (false, true) => "",
            }
        );
    }
    if sessions.len() > limit {
        println!();
        println!("{} more. Use --limit to see them.", sessions.len() - limit);
    }
}

/// A pack's shape, in one line.
fn describe(pack: &PackHealth) -> String {
    let rating = pack
        .rated_mah
        .map(|mah| format!(", {mah} mAh rated"))
        .unwrap_or_default();
    let retired = if pack.retired { ", retired" } else { "" };
    format!(
        "{}S {}{rating}{retired}",
        pack.fingerprint.cells, pack.fingerprint.chemistry
    )
}

/// Seconds as a clock, the way the charger shows them.
pub fn clock(seconds: u32) -> String {
    let (hours, minutes, rest) = (seconds / 3600, (seconds % 3600) / 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{rest:02}")
    } else {
        format!("{minutes}:{rest:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chargedeck_x1::telemetry::Chemistry;

    #[test]
    fn the_record_sits_beside_the_file_the_widget_reads() {
        assert_eq!(
            directory("/tmp/group/state.json", None),
            PathBuf::from("/tmp/group/history")
        );
        assert_eq!(
            metrics_file("/tmp/group/state.json"),
            PathBuf::from("/tmp/group/metrics.json")
        );
        // A bare filename still lands somewhere sensible.
        assert_eq!(directory("state.json", None), PathBuf::from("./history"));
        // And an explicit path wins.
        assert_eq!(
            directory("/tmp/group/state.json", Some("/elsewhere")),
            PathBuf::from("/elsewhere")
        );
    }

    #[test]
    fn a_decoded_channel_becomes_a_reading() {
        let channel = Channel {
            index: 1,
            activity: Activity::Charging,
            chemistry: Chemistry::LiHV,
            pack_mv: Some(23_091),
            current_ma: Some(2_031),
            soc_percent: Some(46),
            cells_mv: vec![3_851, 3_850, 3_844, 3_842, 3_858, 3_843],
            resistance_mohm: vec![95, 98, 91, 99, 94, 96],
            set_cells: Some(6),
            elapsed_s: Some(416),
            charge_mah: Some(220),
            target_ma: Some(2_000),
            ..Channel::default()
        };

        let reading = reading(&channel, 1_700_000_000);
        assert_eq!(reading.at, 1_700_000_000);
        assert_eq!(reading.state, RunState::Charging);
        assert_eq!(reading.chemistry, "LiHV");
        assert_eq!(reading.cells, 6);
        assert_eq!(reading.spread_mv, Some(16));
        assert_eq!(reading.elapsed_s, Some(416));
        assert_eq!(reading.resistance_tenths_mohm.len(), 6);
    }

    #[test]
    fn an_unrecognised_state_code_keeps_its_number() {
        // So the recorder can tell "the charger said something I cannot
        // name" apart from "nothing is known", and so the number survives
        // into the record where it can be chased.
        let channel = Channel {
            index: 1,
            activity: Activity::Code(0x7F),
            ..Channel::default()
        };
        assert_eq!(reading(&channel, 0).state, RunState::Unrecognised(0x7F));
        assert!(!reading(&channel, 0).state.is_running());

        let empty = Channel {
            index: 1,
            ..Channel::default()
        };
        assert_eq!(reading(&empty, 0).state, RunState::Unknown);
    }

    #[test]
    fn times_read_the_way_the_charger_shows_them() {
        assert_eq!(clock(59), "0:59");
        assert_eq!(clock(600), "10:00");
        assert_eq!(clock(3_661), "1:01:01");
    }
}
