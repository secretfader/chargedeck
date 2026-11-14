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
        // Always a minute, busy or not. Backing off to five minutes while
        // everything looked idle seemed thrifty and was wrong: a charge
        // starting is exactly the moment the picture changes, and the widget
        // was deciding not to look for it precisely then. It showed an idle
        // channel for minutes after a pack went on.
        //
        // This does not depend on the app nudging the widget, which it also
        // does. A widget that only updates when something else remembers to
        // tell it is a widget that freezes the first time that path breaks.
        let entry = ChargerEntry(date: Date(), state: state)
        let next = Date().addingTimeInterval(60)
        completion(Timeline(entries: [entry], policy: .after(next)))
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

/// What to show when there is nothing to show.
struct NothingYet: View {
    let state: ChargerState?
    /// For the small widget, where there is room for a few words only.
    let short: Bool

    private var message: String { Trouble.describe(state, short: short).0 }
    private var detail: String { Trouble.describe(state, short: short).1 }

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

/// The small widget: one channel, drawn exactly as the medium draws it.
///
/// There is only room for one, so it shows whichever is busy, falling back to
/// the first. It uses the same panel as the medium widget so the two sizes
/// never drift apart.
struct SmallView: View {
    let state: ChargerState?

    var body: some View {
        guard let state, let channel = state.headline else {
            return AnyView(
                NothingYet(state: state, short: true)
            )
        }
        let stale = state.isStale()

        return AnyView(
            VStack(alignment: .leading, spacing: 6) {
                ChannelPanel(channel: channel)
                Spacer(minLength: 0)
                HStack(spacing: 4) {
                    if stale {
                        Image(systemName: "clock.badge.exclamationmark")
                            .font(.system(size: 9))
                            .foregroundStyle(.orange)
                        Text("stale")
                    } else if let volts = state.input?.voltageMv {
                        Text(String(format: "in %.1f V", Double(volts) / 1000))
                    }
                    Spacer(minLength: 0)
                }
                .font(.system(size: 9, weight: .medium, design: .rounded))
                .foregroundStyle(.tertiary)
            }
            .opacity(stale ? 0.55 : 1)
        )
    }
}

/// One channel, drawn the same way whichever channel it is.
///
/// Both halves of a dual charger get this, identically. An earlier version
/// gave the busy channel a ring and a stat grid and the other one a single
/// line, which made the two sides impossible to compare at a glance and meant
/// the layout jumped around as whichever channel was busy changed.
struct ChannelPanel: View {
    let channel: ChargerState.Channel

    private var tint: Color { StatusInk.color(for: channel.activity) }

    var body: some View {
        VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: 4) {
                Text(channel.label)
                    .font(.system(size: 11, weight: .bold))
                    .foregroundStyle(.primary)
                // Which pack, where the record has worked it out. A charger
                // with two sockets and a shelf of identical batteries is much
                // easier to read when the panel says Tattu 1050 than when it
                // says 6S.
                if let pack = channel.packName, !pack.isEmpty {
                    Text(pack)
                        .font(.system(size: 9, weight: .medium))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
                Spacer(minLength: 0)
                StatusPill(activity: channel.activity)
            }

            HStack(alignment: .center, spacing: 8) {
                ChargeRing(
                    fraction: channel.fraction,
                    percent: channel.socPercent,
                    tint: tint,
                    diameter: 46
                )
                VStack(alignment: .leading, spacing: 2) {
                    Text(channel.volts.map { String(format: "%.2f V", $0) } ?? "--")
                        .font(.system(size: 12, weight: .semibold, design: .rounded))
                    Text(channel.amps.map { String(format: "%.2f A", $0) } ?? "--")
                        .font(.system(size: 12, weight: .medium, design: .rounded))
                        .foregroundStyle(.secondary)
                    Text(channel.powerW.map { "\($0) W" } ?? "--")
                        .font(.system(size: 11, weight: .medium, design: .rounded))
                        .foregroundStyle(.tertiary)
                }
                Spacer(minLength: 0)
            }

            // Always the same four slots, in the same order, whether or not
            // the channel has anything to put in them. A row that appears and
            // disappears moves everything under it.
            HStack(spacing: 0) {
                MicroStat(label: "CELLS", value: channel.cells > 0 ? "\(channel.cells)S" : "--")
                MicroStat(label: "SPREAD", value: channel.spreadMv.map { "\($0)mV" } ?? "--")
                MicroStat(label: "TIME", value: channel.clock ?? "--")
                // Time remaining, which is the one number a person standing
                // over a charger actually wants. Marked with a tilde because
                // it is an estimate, and dimmed when it rests on nothing but
                // the current climb rate rather than on past charges.
                MicroStat(
                    label: "LEFT",
                    value: channel.remaining.map { "~\($0)" } ?? "--",
                    dimmed: channel.etaMeasured != true
                )
            }
        }
    }
}

/// A tiny label over a value, sized for half a medium widget.
struct MicroStat: View {
    let label: String
    let value: String
    /// For a value that is a guess rather than a reading.
    var dimmed = false

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(label)
                .font(.system(size: 8, weight: .medium))
                .foregroundStyle(.tertiary)
            Text(value)
                .font(.system(size: 11, weight: .medium, design: .rounded))
                .foregroundStyle(dimmed ? AnyShapeStyle(.secondary) : AnyShapeStyle(.primary))
                .lineLimit(1)
                .minimumScaleFactor(0.65)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// The medium widget: both channels, side by side and identical.
struct MediumView: View {
    let state: ChargerState?

    var body: some View {
        guard let state, !state.channels.isEmpty else {
            return AnyView(
                NothingYet(state: state, short: false)
            )
        }
        let stale = state.isStale()

        return AnyView(
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 5) {
                    Text(SharedStore.title(for: state))
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                    Spacer(minLength: 0)
                    if stale {
                        Label("stale", systemImage: "clock.badge.exclamationmark")
                            .font(.system(size: 9, weight: .medium))
                            .foregroundStyle(.orange)
                    } else if let volts = state.input?.voltageMv {
                        Text(String(format: "in %.1f V", Double(volts) / 1000))
                            .font(.system(size: 10, weight: .medium, design: .rounded))
                            .foregroundStyle(.tertiary)
                    }
                }

                HStack(alignment: .top, spacing: 10) {
                    ForEach(state.channels) { channel in
                        ChannelPanel(channel: channel)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        if channel.id != state.channels.last?.id {
                            Divider()
                        }
                    }
                }

                Spacer(minLength: 0)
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
        // A real material, not a fill. `.fill.tertiary` is a faint
        // translucent grey: against a plain desktop it passes, and against a
        // photograph it disappears, leaving the text sitting on the
        // wallpaper with nothing behind it. `.regularMaterial` is the frosted
        // panel the system's own widgets use, so this sits on the desktop
        // looking like Weather and Calendar rather than like a mistake.
        .containerBackground(.regularMaterial, for: .widget)
        // Clicking the widget opens Chargedeck. Without this the widget is a
        // dead end on a machine whose menu bar is full.
        .widgetURL(URL(string: "chargedeck://open"))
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
