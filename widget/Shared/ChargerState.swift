import Foundation

/// The charger as the agent last saw it.
///
/// This mirrors the JSON that `chargedeck agent` writes, field for field.
/// Every reading is optional because the charger genuinely reports "no
/// reading" for most of them when nothing is plugged in, and the difference
/// matters: a channel with no pack has no percentage, which is not the same
/// as a pack sitting at nought percent.
struct ChargerState: Codable {
    var schema: Int
    var updated: String
    var ok: Bool
    var error: String?
    var name: String?
    var device: Device?
    var input: Input?
    var channels: [Channel]

    struct Device: Codable {
        var firmware: String
        var hardware: String
        var id: String
        var channels: Int
        var balancePorts: Int
        var maxCurrentMa: Int

        enum CodingKeys: String, CodingKey {
            case firmware, hardware, id, channels
            case balancePorts = "balance_ports"
            case maxCurrentMa = "max_current_ma"
        }
    }

    struct Input: Codable {
        var voltageMv: Int?
        var powerW: Int?

        enum CodingKeys: String, CodingKey {
            case voltageMv = "voltage_mv"
            case powerW = "power_w"
        }
    }

    struct Channel: Codable, Identifiable {
        var label: String
        var index: Int
        var activity: String
        var chemistry: String
        var packMv: Int?
        var currentMa: Int?
        var powerW: Int?
        var socPercent: Int?
        var chargeMah: Int?
        var elapsedS: Int?
        var tempDc: Int?
        var setCells: Int?
        var cells: Int
        var cellsMv: [Int]
        var spreadMv: Int?
        var resistanceTenthsMohm: [Int]
        var targetMv: Int?
        var targetMa: Int?
        var busy: Bool

        /// Which pack the record believes is on this channel.
        ///
        /// A belief, not a measurement. The charger reports no serial number
        /// and nothing that separates one 6S pack from another, so this comes
        /// from matching chemistry and cell count against packs already seen.
        var pack: String?
        /// What the owner calls that pack.
        var packName: String?
        /// The run in progress, as the record identifies it.
        var session: String?
        /// Seconds left, where past charges or the climb rate allow a guess.
        var etaS: Int?
        /// Where that guess came from, in words, as in `from 9 past charges`.
        var etaBasis: String?
        /// Whether the estimate rests on runs that actually happened.
        ///
        /// Shown differently from one extrapolated out of thin air, because
        /// the two deserve different amounts of trust and a display that
        /// renders them identically is quietly lying about one of them.
        var etaMeasured: Bool?

        var id: Int { index }

        enum CodingKeys: String, CodingKey {
            case label, index, activity, chemistry, cells, busy
            case packMv = "pack_mv"
            case currentMa = "current_ma"
            case powerW = "power_w"
            case socPercent = "soc_percent"
            case chargeMah = "charge_mah"
            case elapsedS = "elapsed_s"
            case tempDc = "temp_dc"
            case setCells = "set_cells"
            case cellsMv = "cells_mv"
            case spreadMv = "spread_mv"
            case resistanceTenthsMohm = "resistance_tenths_mohm"
            case targetMv = "target_mv"
            case targetMa = "target_ma"
            case pack
            case packName = "pack_name"
            case session
            case etaS = "eta_s"
            case etaBasis = "eta_basis"
            case etaMeasured = "eta_measured"
        }
    }
}

extension ChargerState {
    /// When the agent took this reading.
    var updatedAt: Date? {
        ISO8601DateFormatter().date(from: updated)
    }

    /// Whether this reading is too old to show as current.
    ///
    /// Three minutes, against an agent that reads every minute. A widget
    /// showing a stale reading with nothing to say it is stale is worse than
    /// one that admits it: a charger that finished and a charger that is
    /// unreachable both look like a charger sitting idle.
    func isStale(now: Date = Date()) -> Bool {
        guard let updatedAt else { return true }
        return now.timeIntervalSince(updatedAt) > 180
    }

    /// The channel worth putting on a small widget.
    ///
    /// A busy one if there is one, otherwise the first. On a dual charger with
    /// one pack on it, that is the pack.
    var headline: Channel? {
        channels.first(where: { $0.busy }) ?? channels.first
    }

    /// Every channel actually doing something.
    var busyChannels: [Channel] {
        channels.filter(\.busy)
    }
}

/// What to say when there is no reading to draw.
///
/// There are two very different reasons for an empty widget and they want
/// opposite responses. Nothing has ever been written, so the agent needs
/// starting. Or the agent is running and writing failures, in which case
/// telling somebody to start it sends them to look at the one thing that is
/// already working. The agent records why it failed, so say that instead.
enum Trouble {
    /// The headline and the detail for a state that cannot be drawn.
    static func describe(_ state: ChargerState?, short: Bool) -> (String, String) {
        guard let state else {
            return (
                "No reading",
                short
                    ? "Start the agent from the menu bar."
                    : "Open Chargedeck from the menu bar and start the agent."
            )
        }
        if let error = state.error, !error.isEmpty {
            // The agent is running. It said what went wrong, so pass it on
            // rather than guessing at advice.
            return ("Charger not answering", short ? "Is it switched on?" : error)
        }
        if state.isStale() {
            return (
                "Reading is old",
                short
                    ? "Nothing new for a while."
                    : "Nothing new from the agent for a while. Check it is still running."
            )
        }
        return (
            "No reading from the charger",
            short
                ? "Nothing on either channel."
                : "The charger answered but reported no channels."
        )
    }
}

extension ChargerState.Channel {
    /// Volts, for display.
    var volts: Double? { packMv.map { Double($0) / 1000 } }
    /// Amps, for display.
    var amps: Double? { currentMa.map { Double($0) / 1000 } }
    /// Degrees, for display.
    var celsius: Double? { tempDc.map { Double($0) / 10 } }

    /// Per cell resistance in milliohms. The wire carries tenths.
    var resistanceMohm: [Double] { resistanceTenthsMohm.map { Double($0) / 10 } }

    /// The elapsed time as a clock, which is how the charger shows it.
    var clock: String? {
        guard let elapsedS else { return nil }
        let hours = elapsedS / 3600
        let minutes = (elapsedS % 3600) / 60
        let seconds = elapsedS % 60
        return hours > 0
            ? String(format: "%d:%02d:%02d", hours, minutes, seconds)
            : String(format: "%d:%02d", minutes, seconds)
    }

    /// How full, from 0 to 1, for the ring.
    var fraction: Double? {
        socPercent.map { min(max(Double($0) / 100, 0), 1) }
    }

    /// Time remaining, short enough for a widget, as in `26m` or `1h05`.
    ///
    /// Rounded up to the minute. A charger estimate accurate to the second
    /// would be claiming a precision that nothing behind it has.
    var remaining: String? {
        guard let etaS, etaS > 0 else { return nil }
        let minutes = (etaS + 59) / 60
        if minutes < 60 { return "\(minutes)m" }
        return String(format: "%dh%02d", minutes / 60, minutes % 60)
    }

    /// Time remaining, spelled out for a menu, as in `about 26 min left`.
    var remainingPhrase: String? {
        guard let etaS, etaS > 0 else { return nil }
        let minutes = (etaS + 59) / 60
        let span = minutes < 60
            ? "\(minutes) min"
            : String(format: "%d h %02d min", minutes / 60, minutes % 60)
        return "about \(span) left"
    }
}

/// Where the agent and the widget meet.
enum SharedStore {
    /// The App Group both sides are entitled to.
    static let groupID = "9V73723QAP.com.secretfader.chargedeck"

    /// The shared container, or nil when the entitlement is missing.
    static var containerURL: URL? {
        FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: groupID)
    }

    /// The file the agent writes and the widget reads.
    static var stateURL: URL? {
        containerURL?.appendingPathComponent("state.json")
    }

    /// Settings both sides need, which is why they live in the group rather
    /// than in the app's own defaults. A widget extension cannot see those.
    static var defaults: UserDefaults? {
        UserDefaults(suiteName: groupID)
    }

    /// What the owner calls this charger.
    ///
    /// Separate from the advertised Bluetooth name on purpose. The charger
    /// calls itself `X1 Ultra Ae263`, which is a model number and a fragment
    /// of a MAC address, and is not what anybody calls the thing on their
    /// bench.
    static var displayName: String? {
        get {
            let stored = defaults?.string(forKey: "displayName")?
                .trimmingCharacters(in: .whitespaces)
            return (stored?.isEmpty == false) ? stored : nil
        }
        set {
            let trimmed = newValue?.trimmingCharacters(in: .whitespaces) ?? ""
            defaults?.set(trimmed, forKey: "displayName")
        }
    }

    /// What to put at the top of the widget and the menu.
    ///
    /// The owner's name first, then whatever the charger calls itself, then a
    /// generic word. Never empty.
    static func title(for state: ChargerState?) -> String {
        displayName ?? state?.name ?? "Charger"
    }

    /// Where the agent writes the figures computed from past runs.
    static var metricsURL: URL? {
        containerURL?.appendingPathComponent("metrics.json")
    }

    /// Where the runs themselves are kept.
    static var historyURL: URL? {
        containerURL?.appendingPathComponent("history")
    }

    /// Read the last reading, if there is one.
    static func load() -> ChargerState? {
        guard let stateURL, let data = try? Data(contentsOf: stateURL) else { return nil }
        return try? JSONDecoder().decode(ChargerState.self, from: data)
    }

    /// Read the computed health figures, if the agent has written any.
    static func loadHealth() -> BatteryHealth? {
        guard let metricsURL, let data = try? Data(contentsOf: metricsURL) else { return nil }
        return try? JSONDecoder().decode(BatteryHealth.self, from: data)
    }
}
