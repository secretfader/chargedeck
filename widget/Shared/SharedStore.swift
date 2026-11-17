import Foundation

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
