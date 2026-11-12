import SwiftUI
import WidgetKit

/// One frame of the widget's timeline.
struct ChargerEntry: TimelineEntry {
    let date: Date
    let state: ChargerState?
}

/// Reads whatever the agent last wrote.
///
/// The extension does no Bluetooth and no waiting. It is woken to draw and put
/// away again, so all it may do is read a file and return. Everything slow
/// happens in the agent, on the other side of the shared container.
struct ChargerProvider: TimelineProvider {
    func placeholder(in context: Context) -> ChargerEntry {
        ChargerEntry(date: Date(), state: nil)
    }

    func getSnapshot(in context: Context, completion: @escaping (ChargerEntry) -> Void) {
        completion(ChargerEntry(date: Date(), state: SharedStore.load()))
    }

    func getTimeline(in context: Context, completion: @escaping (Timeline<ChargerEntry>) -> Void) {
        let state = SharedStore.load()
        // Ask to be redrawn sooner while something is charging, since the
        // numbers are moving then and stale ones mislead. When everything is
        // idle the picture does not change, so there is nothing to gain by
        // spending the refresh budget on it.
        let busy = state?.busyChannels.isEmpty == false
        let next = Date().addingTimeInterval(busy ? 60 : 300)
        let entry = ChargerEntry(date: Date(), state: state)
        completion(Timeline(entries: [entry], policy: .after(next)))
    }
}

/// Status colour, reserved for state and never used as decoration.
///
/// Always drawn alongside the status word rather than instead of it. Colour
/// alone is not a label, and a charger that says "fault" in grey text is still
/// legible to somebody who cannot see the red.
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

/// The state of charge ring.
///
/// One hue for magnitude, on a recessive track. The number sits inside it
/// rather than beside it, so the ring and its value read as one thing.
struct ChargeRing: View {
    let fraction: Double?
    let percent: Int?
    let tint: Color
    var diameter: CGFloat = 62

    var body: some View {
        ZStack {
            Circle()
                .stroke(Color.secondary.opacity(0.18), lineWidth: 7)
            if let fraction {
                Circle()
                    .trim(from: 0, to: fraction)
                    .stroke(tint, style: StrokeStyle(lineWidth: 7, lineCap: .round))
                    .rotationEffect(.degrees(-90))
            }
            if let percent {
                Text("\(percent)%")
                    .font(.system(size: diameter * 0.26, weight: .semibold, design: .rounded))
                    .foregroundStyle(.primary)
            } else {
                // No pack is not nought percent, and must not look like it.
                Text("--")
                    .font(.system(size: diameter * 0.26, weight: .semibold, design: .rounded))
                    .foregroundStyle(.secondary)
            }
        }
        .frame(width: diameter, height: diameter)
    }
}

/// A label over a value, which is most of what this widget is.
struct Stat: View {
    let label: String
    let value: String

    var body: some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(label)
                .font(.system(size: 9, weight: .medium))
                .foregroundStyle(.tertiary)
            Text(value)
                .font(.system(size: 13, weight: .medium, design: .rounded))
                .foregroundStyle(.primary)
                .lineLimit(1)
                .minimumScaleFactor(0.7)
        }
    }
}

/// The status word with its colour and its icon together.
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

/// What to show when there is nothing to show.
struct NothingYet: View {
    let message: String
    let detail: String

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Image(systemName: "bolt.slash")
                .font(.system(size: 18))
                .foregroundStyle(.tertiary)
            Text(message)
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(.primary)
            Text(detail)
                .font(.system(size: 10))
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
    }
}

/// The small widget: one channel, the one that is doing something.
struct SmallView: View {
    let state: ChargerState?

    var body: some View {
        guard let state, let channel = state.headline else {
            return AnyView(
                NothingYet(
                    message: "No reading",
                    detail: "Open Chargedeck and start the agent."
                )
            )
        }
        let stale = state.isStale()
        let tint = StatusInk.color(for: channel.activity)

        return AnyView(
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 4) {
                    Text("Channel \(channel.label)")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(.primary)
                    Spacer(minLength: 0)
                    if stale {
                        Image(systemName: "clock.badge.exclamationmark")
                            .font(.system(size: 10))
                            .foregroundStyle(.orange)
                    }
                }

                HStack(alignment: .center, spacing: 10) {
                    ChargeRing(
                        fraction: channel.fraction,
                        percent: channel.socPercent,
                        tint: tint
                    )
                    VStack(alignment: .leading, spacing: 3) {
                        StatusPill(activity: channel.activity)
                        if let volts = channel.volts {
                            Text(String(format: "%.2f V", volts))
                                .font(.system(size: 13, weight: .medium, design: .rounded))
                        }
                        if let amps = channel.amps {
                            Text(String(format: "%.2f A", amps))
                                .font(.system(size: 13, weight: .medium, design: .rounded))
                                .foregroundStyle(.secondary)
                        }
                    }
                }

                Spacer(minLength: 0)

                HStack(spacing: 8) {
                    if channel.cells > 0 {
                        Text("\(channel.cells)S")
                    }
                    if let spread = channel.spreadMv {
                        Text("\(spread) mV")
                    }
                    if let clock = channel.clock {
                        Text(clock)
                    }
                }
                .font(.system(size: 10, weight: .medium, design: .rounded))
                .foregroundStyle(.secondary)
            }
            .opacity(stale ? 0.55 : 1)
        )
    }
}

/// The medium widget: both channels, the cells, and the supply.
struct MediumView: View {
    let state: ChargerState?

    var body: some View {
        guard let state, let channel = state.headline else {
            return AnyView(
                NothingYet(
                    message: "No reading from the charger",
                    detail: "Open Chargedeck and start the agent, then this fills in."
                )
            )
        }
        let stale = state.isStale()
        let tint = StatusInk.color(for: channel.activity)

        return AnyView(
            VStack(alignment: .leading, spacing: 7) {
                HStack(spacing: 5) {
                    Text(state.name ?? "Charger")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                    Spacer(minLength: 0)
                    if stale {
                        Label("stale", systemImage: "clock.badge.exclamationmark")
                            .font(.system(size: 9, weight: .medium))
                            .foregroundStyle(.orange)
                    } else if let input = state.input, let volts = input.voltageMv {
                        Text(String(format: "in %.1f V", Double(volts) / 1000))
                            .font(.system(size: 10, weight: .medium, design: .rounded))
                            .foregroundStyle(.tertiary)
                    }
                }

                HStack(alignment: .top, spacing: 12) {
                    VStack(spacing: 4) {
                        ChargeRing(
                            fraction: channel.fraction,
                            percent: channel.socPercent,
                            tint: tint,
                            diameter: 58
                        )
                        Text("ch \(channel.label)")
                            .font(.system(size: 10, weight: .semibold))
                            .foregroundStyle(.secondary)
                        StatusPill(activity: channel.activity)
                    }

                    VStack(alignment: .leading, spacing: 6) {
                        HStack(spacing: 14) {
                            Stat(
                                label: "PACK",
                                value: channel.volts.map { String(format: "%.2f V", $0) } ?? "--"
                            )
                            Stat(
                                label: "CURRENT",
                                value: channel.amps.map { String(format: "%.2f A", $0) } ?? "--"
                            )
                            Stat(
                                label: "POWER",
                                value: channel.powerW.map { "\($0) W" } ?? "--"
                            )
                        }
                        HStack(spacing: 14) {
                            Stat(
                                label: "CELLS",
                                value: channel.cells > 0 ? "\(channel.cells)S" : "--"
                            )
                            Stat(
                                label: "SPREAD",
                                value: channel.spreadMv.map { "\($0) mV" } ?? "--"
                            )
                            Stat(label: "TIME", value: channel.clock ?? "--")
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }

                Spacer(minLength: 0)

                // The other channels, one line each, so a second pack on
                // charge is never invisible just because it is not the
                // headline.
                ForEach(state.channels.filter { $0.index != channel.index }) { other in
                    HStack(spacing: 6) {
                        Text("ch \(other.label)")
                            .font(.system(size: 10, weight: .semibold))
                            .foregroundStyle(.secondary)
                        StatusPill(activity: other.activity)
                        if let volts = other.volts, volts > 0 {
                            Text(String(format: "%.2f V", volts))
                                .font(.system(size: 10, design: .rounded))
                                .foregroundStyle(.secondary)
                        }
                        if let percent = other.socPercent {
                            Text("\(percent)%")
                                .font(.system(size: 10, design: .rounded))
                                .foregroundStyle(.secondary)
                        }
                        Spacer(minLength: 0)
                    }
                }
            }
            .opacity(stale ? 0.55 : 1)
        )
    }
}

/// The widget itself.
struct ChargedeckWidgetEntryView: View {
    @Environment(\.widgetFamily) private var family
    let entry: ChargerEntry

    var body: some View {
        Group {
            switch family {
            case .systemSmall: SmallView(state: entry.state)
            default: MediumView(state: entry.state)
            }
        }
        .containerBackground(.fill.tertiary, for: .widget)
    }
}

struct ChargedeckWidget: Widget {
    let kind = "ChargedeckWidget"

    var body: some WidgetConfiguration {
        StaticConfiguration(kind: kind, provider: ChargerProvider()) { entry in
            ChargedeckWidgetEntryView(entry: entry)
        }
        .configurationDisplayName("Charger")
        .description("Live state of your Ovonic X1 Ultra.")
        .supportedFamilies([.systemSmall, .systemMedium])
    }
}

@main
struct ChargedeckWidgetBundle: WidgetBundle {
    var body: some Widget {
        ChargedeckWidget()
    }
}
