//! Made up runs, shaped like real ones, for the tests in this crate.
//!
//! The curve matters more than the totals. A lithium charge does not climb
//! evenly: it holds the set current up to about ninety per cent and then
//! tapers, so the last tenth takes a disproportionate share of the time.
//! Tests built on an evenly climbing curve would let an estimator that
//! ignores the taper look correct, which is the one mistake worth catching.

use crate::pack::Fingerprint;
use crate::reading::{Kind, Reading, RunState};
use crate::session::Session;

/// Where the constant current phase gives way to the taper.
const KNEE_SOC: u8 = 90;

/// The share of the run spent above the knee.
const KNEE_SHARE: f64 = 0.3;

/// A finished charge with a realistically shaped curve.
pub fn charge(id: &str, started: i64, start_soc: u8, charge_mah: u32, duration_s: u32) -> Session {
    Session {
        id: id.to_string(),
        pack: Some("lihv-6s".to_string()),
        channel: 1,
        kind: Kind::Charge,
        fingerprint: Fingerprint::new("LiHV", 6),
        started,
        updated: started + i64::from(duration_s),
        ended: Some(started + i64::from(duration_s)),
        complete: true,
        resumed: false,
        target_ma: Some(2_000),
        target_mv: Some(25_200),
        start_soc: Some(start_soc),
        end_soc: Some(100),
        start_pack_mv: Some(22_000),
        end_pack_mv: Some(25_200),
        charge_mah: Some(charge_mah),
        energy_mwh: Some(u64::from(charge_mah) * 23),
        duration_s: Some(duration_s),
        peak_current_ma: Some(2_000),
        peak_temp_dc: Some(280),
        max_spread_mv: Some(30),
        end_spread_mv: Some(12),
        end_resistance_tenths_mohm: vec![95, 98, 91, 99, 94, 96],
        end_current_ma: Some(2_000),
        unrecognised: Vec::new(),
        samples: duration_s / 60,
        trace: Vec::new(),
        curve: curve(start_soc, duration_s),
    }
}

/// A curve that holds a steady climb and then tapers, as a charge does.
pub fn curve(start_soc: u8, duration_s: u32) -> Vec<(u8, u32)> {
    let knee = f64::from(duration_s) * (1.0 - KNEE_SHARE);
    (start_soc..=100)
        .map(|soc| {
            let elapsed = if soc <= KNEE_SOC {
                let span = f64::from(KNEE_SOC - start_soc).max(1.0);
                knee * f64::from(soc - start_soc) / span
            } else {
                let span = f64::from(100 - KNEE_SOC);
                knee + (f64::from(duration_s) - knee) * f64::from(soc - KNEE_SOC) / span
            };
            (soc, elapsed.round() as u32)
        })
        .collect()
}

/// A reading describing a charge in progress at a given point.
pub fn live(soc: u8, elapsed_s: u32) -> Reading {
    Reading {
        at: 1_000_000 + i64::from(elapsed_s),
        channel: 1,
        state: RunState::Charging,
        chemistry: "LiHV".to_string(),
        set_cells: Some(6),
        cells: 6,
        pack_mv: Some(22_000 + u32::from(soc) * 32),
        current_ma: Some(2_000),
        charge_mah: Some(u32::from(soc) * 10),
        elapsed_s: Some(elapsed_s),
        soc_percent: Some(soc),
        temp_dc: Some(270),
        spread_mv: Some(14),
        resistance_tenths_mohm: vec![95, 98, 91, 99, 94, 96],
        target_ma: Some(2_000),
        target_mv: Some(25_200),
    }
}

/// The run in progress that goes with [`live`].
pub fn open(start_soc: u8, soc: u8, elapsed_s: u32) -> Session {
    let mut session = charge(
        "c1-open",
        1_000_000,
        start_soc,
        u32::from(soc) * 10,
        elapsed_s,
    );
    session.id = "c1-open".to_string();
    session.ended = None;
    session.complete = false;
    session.end_soc = Some(soc);
    session.duration_s = Some(elapsed_s);
    // Only as much of the curve as has actually happened.
    session.curve = curve(start_soc, elapsed_s * 2)
        .into_iter()
        .filter(|(at, _)| *at <= soc)
        .collect();
    session
}
