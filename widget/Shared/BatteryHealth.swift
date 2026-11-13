import Foundation

/// What months of charging add up to.
///
/// Mirrors `metrics.json`, which the agent rewrites whenever a run ends. The
/// agent does the arithmetic because it is the side that holds the record;
/// everything here is a plain container so that drawing it never has to
/// decide which runs count, what a cycle is, or how capacity is measured.
struct BatteryHealth: Codable {
    var schema: Int
    var updated: String
    var sessions: Int
    var totalChargeMah: Int
    var totalEnergyMwh: Int
    var packs: [Pack]

    enum CodingKeys: String, CodingKey {
        case schema, updated, sessions, packs
        case totalChargeMah = "total_charge_mah"
        case totalEnergyMwh = "total_energy_mwh"
    }

    /// One battery and everything the record knows about it.
    struct Pack: Codable, Identifiable {
        var pack: String
        var name: String
        var fingerprint: Fingerprint
        var ratedMah: Int?
        var retired: Bool
        var charges: Int
        var interrupted: Int
        var discharges: Int
        var totalChargeMah: Int
        var totalEnergyMwh: Int
        var equivalentCycles: Double?
        var averageChargeMah: Int?
        var medianChargeS: Int?
        var capacityMah: Int?
        var capacityFirstMah: Int?
        var healthPercent: Int?
        var healthAgainstRating: Bool
        var resistanceMohm: Double?
        var resistanceFirstMohm: Double?
        var endSpreadMv: Int?
        var firstCharge: Int?
        var lastCharge: Int?
        var points: [Point]

        var id: String { pack }

        enum CodingKeys: String, CodingKey {
            case pack, name, fingerprint, retired, charges, interrupted, discharges, points
            case ratedMah = "rated_mah"
            case totalChargeMah = "total_charge_mah"
            case totalEnergyMwh = "total_energy_mwh"
            case equivalentCycles = "equivalent_cycles"
            case averageChargeMah = "average_charge_mah"
            case medianChargeS = "median_charge_s"
            case capacityMah = "capacity_mah"
            case capacityFirstMah = "capacity_first_mah"
            case healthPercent = "health_percent"
            case healthAgainstRating = "health_against_rating"
            case resistanceMohm = "resistance_mohm"
            case resistanceFirstMohm = "resistance_first_mohm"
            case endSpreadMv = "end_spread_mv"
            case firstCharge = "first_charge"
            case lastCharge = "last_charge"
        }
    }

    /// What the charger can tell about a pack without being told.
    struct Fingerprint: Codable {
        var chemistry: String
        var cells: Int
    }

    /// One run, as a point on a chart.
    struct Point: Codable, Identifiable {
        var session: String
        var at: Int
        var complete: Bool
        var chargeMah: Int?
        var capacityMah: Int?
        var durationS: Int?
        var startSoc: Int?
        var endSoc: Int?
        var targetMa: Int?
        var energyMwh: Int?
        var endSpreadMv: Int?
        var resistanceMohm: Double?
        var peakTempDc: Int?

        var id: String { session }

        /// When the run happened.
        var date: Date { Date(timeIntervalSince1970: TimeInterval(at)) }

        enum CodingKeys: String, CodingKey {
            case session, at, complete
            case chargeMah = "charge_mah"
            case capacityMah = "capacity_mah"
            case durationS = "duration_s"
            case startSoc = "start_soc"
            case endSoc = "end_soc"
            case targetMa = "target_ma"
            case energyMwh = "energy_mwh"
            case endSpreadMv = "end_spread_mv"
            case resistanceMohm = "resistance_mohm"
            case peakTempDc = "peak_temp_dc"
        }
    }
}

extension BatteryHealth {
    /// One pack by identifier.
    func pack(_ id: String?) -> Pack? {
        guard let id else { return nil }
        return packs.first { $0.pack == id }
    }
}

extension BatteryHealth.Pack {
    /// The pack's shape, as in `6S LiHV`.
    var shape: String {
        "\(fingerprint.cells)S \(fingerprint.chemistry)"
    }

    /// Whether there is enough here to say anything about wear.
    ///
    /// Two complete charges is the floor. One measurement of capacity is a
    /// reading, not a trend, and drawing a line through it would invite
    /// conclusions the data cannot support.
    var hasTrend: Bool {
        points.filter { $0.capacityMah != nil }.count >= 2
    }

    /// Only the runs that measured something, oldest first.
    var measured: [BatteryHealth.Point] {
        points.filter { $0.capacityMah != nil }
    }

    /// Typical time for a completed charge, spelled out.
    var typicalCharge: String? {
        guard let seconds = medianChargeS else { return nil }
        let minutes = seconds / 60
        if minutes < 60 { return "\(minutes) min" }
        return String(format: "%d h %02d min", minutes / 60, minutes % 60)
    }

    /// How resistance has moved since the record began, as a percentage.
    ///
    /// Rising internal resistance is the clearest sign of a pack ageing, and
    /// it moves well before capacity does.
    var resistanceChange: Int? {
        guard let now = resistanceMohm, let first = resistanceFirstMohm, first > 0 else {
            return nil
        }
        return Int(((now - first) / first * 100).rounded())
    }
}
