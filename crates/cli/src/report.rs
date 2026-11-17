//! Everything this binary prints.
//!
//! Gathered in one file because the output is the product. A charger tool that
//! decodes correctly and prints a wall of hex has not helped anybody, and the
//! formatting decisions are easier to keep consistent when they are next to
//! each other.
//!
//! One rule throughout: a number worked out from a guessed field map is marked
//! as a guess, every time it is printed. The whole protocol is provisional, and
//! output that does not say so turns a hypothesis into a remembered fact.

use chargedeck_ble::{hex, short, Characteristic, Survey};
use chargedeck_x1::analyze::{Analysis, Behaviour, CellBlock};
use chargedeck_x1::frame::{ChecksumGuess, FramingGuess};
use chargedeck_x1::telemetry::Channel;

/// Print what a scan found.
pub fn survey(survey: &Survey, all: bool) {
    let shown = if all {
        &survey.everything
    } else {
        &survey.candidates
    };

    if survey.everything.is_empty() {
        println!("Nothing at all answered the scan.");
        println!();
        println!("That usually means this terminal has no Bluetooth permission rather than");
        println!("that nothing is in range. Check System Settings, Privacy and Security,");
        println!("Bluetooth, and add the terminal app.");
        return;
    }

    println!(
        "{} device{} in range, {} look{} like a charger.",
        survey.everything.len(),
        plural(survey.everything.len()),
        survey.candidates.len(),
        if survey.candidates.len() == 1 {
            "s"
        } else {
            ""
        }
    );
    println!();

    if shown.is_empty() {
        println!("None of them advertise a name this knows about. Run again with --all to");
        println!("see everything, and look for the charger by signal strength: walk it to");
        println!("the laptop and the strongest unnamed device is usually the one.");
        return;
    }

    for sighting in shown {
        println!(
            "  {:<28} {:>8}  {}",
            sighting.name.as_deref().unwrap_or("(unnamed)"),
            sighting
                .rssi
                .map_or_else(|| "?".to_string(), |rssi| format!("{rssi} dBm")),
            sighting.id
        );
        if !sighting.services.is_empty() {
            println!("      services: {}", sighting.services.join(" "));
        }
        for (company, data) in &sighting.manufacturer {
            println!("      maker {company:#06X}: {}", hex(data));
        }
    }

    if !all && survey.candidates.is_empty() {
        println!();
        println!("Run with --all to see the rest.");
    }
}

/// Print everything a connected device exposes.
pub fn gatt(characteristics: &[Characteristic]) {
    if characteristics.is_empty() {
        println!("The device exposes nothing. That is unusual and probably a failed");
        println!("discovery rather than an empty device; try again.");
        return;
    }

    let mut service = None;
    for characteristic in characteristics {
        if service != Some(characteristic.service) {
            println!();
            println!("service {}", short(&characteristic.service));
            service = Some(characteristic.service);
        }
        println!(
            "    {:<40} {}",
            short(&characteristic.uuid),
            characteristic.properties.flags()
        );
    }

    println!();
    let pushes: Vec<String> = characteristics
        .iter()
        .filter(|characteristic| characteristic.properties.pushes())
        .map(|characteristic| short(&characteristic.uuid))
        .collect();
    let writable: Vec<String> = characteristics
        .iter()
        .filter(|characteristic| characteristic.properties.writable())
        .map(|characteristic| short(&characteristic.uuid))
        .collect();

    println!(
        "{} characteristic{} across {} service{}.",
        characteristics.len(),
        plural(characteristics.len()),
        characteristics
            .iter()
            .map(|characteristic| characteristic.service)
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        plural(
            characteristics
                .iter()
                .map(|characteristic| characteristic.service)
                .collect::<std::collections::BTreeSet<_>>()
                .len()
        )
    );
    if pushes.is_empty() {
        println!("None of them can notify, so this device will never push anything on its");
        println!("own. Either it is the wrong device or the status has to be polled.");
    } else {
        println!("Status should arrive on: {}", pushes.join(" "));
    }
    if !writable.is_empty() {
        println!("Commands would go to: {}", writable.join(" "));
    }
}

/// One channel on one line.
fn channel_line(channel: &Channel) -> String {
    let mut parts = vec![format!("  ch {} {}", channel.label(), channel.activity)];
    if let Some(pack) = channel.pack_mv {
        parts.push(format!("{:.3} V", pack as f64 / 1000.0));
    }
    if channel.cells() > 0 {
        parts.push(format!("{}S", channel.cells()));
    }
    if let Some(current) = channel.current_ma {
        parts.push(format!("{:.2} A", f64::from(current) / 1000.0));
    }
    // The charger's own figure where it gave one, since it accounts for
    // whatever the charger accounts for. Volts times amps only as a fallback.
    match (channel.power_w, channel.power_mw()) {
        (Some(watts), _) => parts.push(format!("{watts} W")),
        (None, Some(milliwatts)) => parts.push(format!("{:.1} W", milliwatts as f64 / 1000.0)),
        (None, None) => {}
    }
    if let Some(charge) = channel.charge_mah {
        parts.push(format!("{charge} mAh"));
    }
    if let Some(elapsed) = channel.elapsed_s {
        parts.push(clock(elapsed));
    }
    if let Some(temp) = channel.temp_dc {
        parts.push(format!("{:.1} C", f64::from(temp) / 10.0));
    }
    if let Some(soc) = channel.soc_percent {
        parts.push(format!("{soc}%"));
    }
    if channel.chemistry != chargedeck_x1::Chemistry::Unknown {
        parts.push(channel.chemistry.to_string());
    }
    parts.join("  ")
}

/// Seconds as hours, minutes and seconds.
pub fn clock(seconds: u32) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let rest = seconds % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{rest:02}")
    } else {
        format!("{minutes}:{rest:02}")
    }
}

/// Print one frame as hex, with its check result.
pub fn frame(
    at: std::time::Duration,
    characteristic: &chargedeck_ble::Uuid,
    bytes: &[u8],
    checked: Option<bool>,
) {
    let mark = match checked {
        Some(true) => " ok",
        Some(false) => " BAD CHECK",
        None => "",
    };
    println!(
        "[{:>8.3}] {:<8} {:>3}B {}{mark}",
        at.as_secs_f64(),
        short(characteristic),
        bytes.len(),
        hex(bytes)
    );
}

/// Print what the framing guesses found.
pub fn framing(guesses: &[FramingGuess]) {
    if guesses.is_empty() {
        println!("No sync pattern. Every notification starts differently, so either each");
        println!("one is a whole frame on its own, or there are not enough of them yet.");
        return;
    }
    for guess in guesses {
        println!(
            "  {} starts {} of {} payloads",
            hex(&guess.framing.sync),
            guess.starts,
            guess.payloads
        );
    }
}

/// Print what the checksum guesses found.
pub fn checksums(guesses: &[ChecksumGuess]) {
    if guesses.is_empty() {
        println!("No integrity check this knows about fits. Either these frames carry none,");
        println!("or the frame boundaries are in the wrong place. The second is likelier.");
        return;
    }
    for guess in guesses.iter().take(5) {
        println!(
            "  {:<28} over bytes {}.. passes {} of {}{}",
            guess.checksum.to_string(),
            guess.skip,
            guess.passed,
            guess.tried,
            if guess.convincing() {
                "   <- this one"
            } else {
                ""
            }
        );
    }
}

/// Print a whole analysis of one group of frames.
pub fn analysis(analysis: &Analysis) {
    println!();
    println!("{}", analysis.group);
    println!(
        "  {} frame{}, {} of {} byte{} never changed",
        analysis.frames,
        plural(analysis.frames),
        analysis.constants.len(),
        analysis.constants.len().max(
            analysis
                .fields
                .iter()
                .map(|f| f.field.at)
                .max()
                .unwrap_or(0)
                + 1
        ),
        plural(analysis.constants.len())
    );

    if !analysis.constants.is_empty() {
        let constants: Vec<String> = analysis
            .constants
            .iter()
            .map(|(at, value)| format!("{at}={value:02X}"))
            .collect();
        println!("  constant: {}", constants.join(" "));
    }

    if analysis.cell_blocks.is_empty() {
        println!("  no run of cell voltages. If a pack was on charge during this capture,");
        println!("  the cells are not two byte millivolts, which is worth knowing.");
    } else {
        for block in &analysis.cell_blocks {
            println!("  {}", cell_block(block));
        }
    }

    let worth_showing: Vec<&Behaviour> = analysis
        .fields
        .iter()
        .filter(|behaviour| !behaviour.meanings.is_empty())
        .take(24)
        .collect();
    if worth_showing.is_empty() {
        println!("  nothing moved in a way that reads as a physical quantity.");
        return;
    }
    println!("  fields that moved and read as something:");
    for behaviour in worth_showing {
        let meanings: Vec<String> = behaviour
            .meanings
            .iter()
            .map(|meaning| meaning.to_string())
            .collect();
        println!(
            "    {:<22} {} to {}{}  {}",
            behaviour.field.label(),
            behaviour.low,
            behaviour.high,
            if behaviour.monotonic { " rising" } else { "" },
            meanings.join(" | ")
        );
    }
}

/// One cell block, described.
fn cell_block(block: &CellBlock) -> String {
    format!(
        "{} cells at offset {} ({}), {:.3} V to {:.3} V",
        block.cells,
        block.at,
        block.endian,
        block.low_mv as f64 / 1000.0,
        block.high_mv as f64 / 1000.0
    )
}

/// An s, where there should be one.
fn plural(count: usize) -> &'static str {
    if count == 1 {
        ""
    } else {
        "s"
    }
}

/// Print what the charger said about itself.
pub fn system_info(info: &chargedeck_x1::ovonic::SystemInfo) {
    println!(
        "{} channel(s), {} balance ports, firmware {}.{}.{}, hardware {}.{}.{}, id {}",
        info.channels,
        info.balance_ports,
        info.software.0,
        info.software.1,
        info.software.2,
        info.hardware.0,
        info.hardware.1,
        info.hardware.2,
        info.device_id
    );
    println!("max current {:.1} A", info.max_current_ma as f64 / 1000.0);
    println!();
}

/// Print one decoded channel, with the supply alongside it.
pub fn reading(
    channel: &Channel,
    input: Option<chargedeck_x1::ovonic::Input>,
    at: std::time::Duration,
) {
    let supply = match input {
        Some(input) => {
            let volts = input
                .voltage_mv
                .map(|millivolts| format!("  in {:.2} V", millivolts as f64 / 1000.0))
                .unwrap_or_default();
            let watts = input
                .power_w
                .map(|watts| format!(" {watts} W"))
                .unwrap_or_default();
            format!("{volts}{watts}")
        }
        None => String::new(),
    };
    println!("[{:>8.3}]{supply}", at.as_secs_f64());
    println!("{}", channel_line(channel));
    if !channel.cells_mv.is_empty() {
        let cells: Vec<String> = channel
            .cells_mv
            .iter()
            .map(|millivolts| format!("{:.3}", *millivolts as f64 / 1000.0))
            .collect();
        println!(
            "    cells {}  spread {}",
            cells.join(" "),
            channel
                .cell_spread_mv()
                .map_or_else(|| "?".to_string(), |spread| format!("{spread} mV"))
        );
    }
    if !channel.resistance_mohm.is_empty() {
        // The charger reports tenths of a milliohm, which is what the app's
        // own log says it divides by ten to display.
        let resistances: Vec<String> = channel
            .resistance_mohm
            .iter()
            .map(|raw| format!("{:.1}", *raw as f64 / 10.0))
            .collect();
        println!("    resistance {} mOhm", resistances.join(" "));
    }
    if let (Some(volts), Some(amps)) = (channel.target_mv, channel.target_ma) {
        println!(
            "    target {:.3} V at {:.2} A",
            volts as f64 / 1000.0,
            amps as f64 / 1000.0
        );
    }
    if let Some((set, measured)) = channel.cell_count_mismatch() {
        println!("    WARNING: set to {set}S but {measured} cells are connected");
    }
}

/// Print the charger's settings, in the terms the charger uses.
pub fn settings(settings: &chargedeck_x1::ovonic::Settings) {
    println!("name                {}", settings.name);
    println!("buzzer volume       {}", settings.volume);
    println!("when a run ends     sounds {}", settings.chime);
    println!("backlight           {}", settings.backlight);
    println!("language            {}", settings.language);
    println!("input power limit   {} W", settings.input_max_power_w);
    println!(
        "input voltage floor {:.3} V",
        f64::from(settings.input_min_voltage_mv) / 1000.0
    );
    println!(
        "safety timer        {} ({} s)",
        crate::history::clock(u32::from(settings.safety_time_s)),
        settings.safety_time_s
    );
    println!("safety capacity     {} mAh", settings.safety_capacity_mah);
    println!("trickle ends at     {}%", settings.trickle_end_percent);
}

/// Say what a scanned serial turned out to mean.
pub fn scanned(ledger: &chargedeck_history::Ledger, what: &chargedeck_history::Scanned) {
    use chargedeck_history::Scanned;

    let name = |id: &str| {
        ledger
            .packs()
            .get(id)
            .map(|pack| pack.name.clone())
            .unwrap_or_else(|| id.to_string())
    };
    let label = |channel: u8| match channel {
        1 => "A".to_string(),
        2 => "B".to_string(),
        other => other.to_string(),
    };

    match what {
        Scanned::Attached {
            pack,
            channel,
            fresh,
            ..
        } => {
            println!("{} is on channel {}.", name(pack), label(*channel));
            if *fresh {
                println!("That serial is new, so it has a pack of its own now.");
                println!("Name it with: chargedeck pack name {pack} <text>");
            }
        }
        Scanned::Waiting {
            pack,
            channel,
            fresh,
        } => {
            match channel {
                Some(channel) => println!(
                    "Nothing running on channel {}. {} will claim it when it starts.",
                    label(*channel),
                    name(pack)
                ),
                None => println!(
                    "Nothing running. {} will claim the next run to start.",
                    name(pack)
                ),
            }
            if *fresh {
                println!("That serial is new, so it has a pack of its own now.");
            }
        }
        Scanned::Ambiguous { channels } => {
            let which: Vec<String> = channels.iter().map(|c| label(*c)).collect();
            println!(
                "Both {} started together, so nothing here can say which this is.",
                which.join(" and ")
            );
            println!("Say which: chargedeck bind <serial> --channel {}", which[0]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chargedeck_x1::telemetry::Activity;

    #[test]
    fn a_clock_grows_an_hours_field_only_when_it_needs_one() {
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(59), "0:59");
        assert_eq!(clock(600), "10:00");
        assert_eq!(clock(3_661), "1:01:01");
    }

    #[test]
    fn a_channel_line_holds_everything_known_and_skips_the_rest() {
        let channel = Channel {
            index: 1,
            activity: Activity::Charging,
            pack_mv: Some(15_190),
            current_ma: Some(8_000),
            cells_mv: vec![3_800, 3_805, 3_790, 3_795],
            elapsed_s: Some(125),
            ..Channel::default()
        };
        let line = channel_line(&channel);
        assert!(line.contains("ch A charging"));
        assert!(line.contains("15.190 V"));
        assert!(line.contains("4S"));
        assert!(line.contains("8.00 A"));
        assert!(line.contains("121.5 W"));
        assert!(line.contains("2:05"));
        // Nothing invented for the fields that were not set.
        assert!(!line.contains("mAh"));
        assert!(!line.contains(" C"));
    }

    #[test]
    fn a_cell_block_reads_as_a_sentence() {
        let block = CellBlock {
            at: 3,
            cells: 4,
            endian: chargedeck_x1::analyze::Endian::Little,
            low_mv: 3_790,
            high_mv: 3_805,
        };
        assert_eq!(
            cell_block(&block),
            "4 cells at offset 3 (le), 3.790 V to 3.805 V"
        );
    }
}
