import SwiftUI

/// Status colour, reserved for state and never used as decoration.
///
/// Always drawn alongside the status word rather than instead of it. Colour
/// alone is not a label: a charger that says "fault" stays legible to somebody
/// who cannot see the red, and on a desktop full of other windows the word is
/// what actually gets read.
///
/// Shared by the widget and the menu bar so the two never disagree about what
/// a state looks like.
enum StatusInk {
    static func color(for activity: String) -> Color {
        switch activity {
        case "charging": return .green
        case "discharging": return .orange
        case "balancing", "storage": return .blue
        case "done": return .teal
        case "fault": return .red
        default: return .secondary
        }
    }

    static func symbol(for activity: String) -> String {
        switch activity {
        case "charging": return "bolt.fill"
        case "discharging": return "arrow.down.circle.fill"
        case "balancing", "storage": return "scalemass.fill"
        case "done": return "checkmark.circle.fill"
        case "fault": return "exclamationmark.triangle.fill"
        default: return "pause.circle.fill"
        }
    }
}

/// The status word with its colour and its icon together, never one alone.
struct StatusPill: View {
    let activity: String

    var body: some View {
        HStack(spacing: 3) {
            Image(systemName: StatusInk.symbol(for: activity))
                .font(.system(size: 9, weight: .semibold))
            Text(activity)
                .font(.system(size: 10, weight: .semibold))
        }
        .foregroundStyle(StatusInk.color(for: activity))
    }
}
