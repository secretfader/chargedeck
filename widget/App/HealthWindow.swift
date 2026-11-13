import Charts
import SwiftUI

/// The deeper look: what months of charging say about a pack.
///
/// The widget answers "what is happening now" in a glance. This answers the
/// questions a glance cannot: is this battery still worth flying, how many
/// cycles has it done, is it getting worse. Those only exist in the record,
/// so this view is entirely driven by `metrics.json` and never touches the
/// charger.
struct HealthWindow: View {
    @ObservedObject var agent: AgentController
    @State private var selected: String?
    @State private var editing = false
    @State private var draftName = ""
    @State private var draftRating = ""

    private var health: BatteryHealth? { agent.health }

    private var pack: BatteryHealth.Pack? {
        guard let health, !health.packs.isEmpty else { return nil }
        return health.packs.first { $0.pack == selected } ?? health.packs.first
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let health, !health.packs.isEmpty {
                picker(health)
                if editing, let pack {
                    editor(pack)
                }
                Divider()
                if let pack {
                    ScrollView { body(for: pack) }
                }
            } else {
                empty
            }
        }
        .frame(minWidth: 560, minHeight: 520)
        .onAppear { agent.reloadHealth() }
    }

    /// Which pack, when there is more than one.
    private func picker(_ health: BatteryHealth) -> some View {
        HStack {
            Picker("Pack", selection: Binding(
                get: { pack?.pack ?? "" },
                set: { selected = $0 }
            )) {
                ForEach(health.packs) { entry in
                    Text(entry.retired ? "\(entry.name) (retired)" : entry.name)
                        .tag(entry.pack)
                }
            }
            .labelsHidden()
            .frame(maxWidth: 260)

            Spacer()

            Button {
                if let pack {
                    draftName = pack.name
                    draftRating = pack.ratedMah.map(String.init) ?? ""
                }
                editing.toggle()
            } label: {
                Label(editing ? "Done" : "Edit", systemImage: "pencil")
            }
            .controlSize(.small)

            Button {
                agent.reloadHealth()
            } label: {
                Label("Refresh", systemImage: "arrow.clockwise")
            }
            .controlSize(.small)
        }
        .padding(12)
    }

    /// Naming a pack, and telling it what the label says it holds.
    ///
    /// The rating is the more valuable of the two. Without it, health can
    /// only be measured against the first charge this program happened to
    /// see, so a pack that was already worn when it arrived reads as perfect.
    /// With it, the number means what people think it means.
    private func editor(_ pack: BatteryHealth.Pack) -> some View {
        HStack(spacing: 10) {
            TextField("Name", text: $draftName)
                .textFieldStyle(.roundedBorder)
                .frame(maxWidth: 220)
                .onSubmit { save(pack) }

            HStack(spacing: 4) {
                TextField("Rated", text: $draftRating)
                    .textFieldStyle(.roundedBorder)
                    .frame(width: 70)
                    .onSubmit { save(pack) }
                Text("mAh")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            Button("Save") { save(pack) }
                .controlSize(.small)
                .keyboardShortcut(.defaultAction)

            Spacer()
        }
        .padding(.horizontal, 12)
        .padding(.bottom, 10)
    }

    private func save(_ pack: BatteryHealth.Pack) {
        let name = draftName.trimmingCharacters(in: .whitespaces)
        if !name.isEmpty, name != pack.name {
            agent.renamePack(pack.pack, to: name)
        }
        // An empty box clears the rating, which is why this is not a guard.
        let wanted = Int(draftRating.trimmingCharacters(in: .whitespaces)) ?? 0
        if wanted != (pack.ratedMah ?? 0) {
            agent.ratePack(pack.pack, mah: wanted)
        }
        editing = false
    }

    @ViewBuilder
    private func body(for pack: BatteryHealth.Pack) -> some View {
        VStack(alignment: .leading, spacing: 18) {
            summary(pack)
            details(pack)

            if pack.hasTrend {
                Chart(
                    title: "Capacity",
                    caption: capacityCaption(pack),
                    points: pack.measured,
                    unit: "mAh",
                    value: { $0.capacityMah.map(Double.init) },
                    reference: pack.ratedMah.map(Double.init)
                )

                if pack.points.contains(where: { $0.resistanceMohm != nil }) {
                    Chart(
                        title: "Internal resistance",
                        caption: resistanceCaption(pack),
                        points: pack.points,
                        unit: "mohm a cell",
                        value: { $0.resistanceMohm },
                        reference: nil
                    )
                }

                if pack.points.contains(where: { $0.endSpreadMv != nil }) {
                    Chart(
                        title: "Cell spread at the end of a charge",
                        caption: "How far apart the cells finish. A pack that will not come together is a pack with a weak cell.",
                        points: pack.points,
                        unit: "mV",
                        value: { $0.endSpreadMv.map(Double.init) },
                        reference: nil
                    )
                }

                if pack.points.contains(where: { $0.durationS != nil }) {
                    Chart(
                        title: "Time to charge",
                        caption: "Complete charges only. A rise here usually means the charges began from a lower state of charge, not that anything is wrong.",
                        points: pack.points.filter { $0.complete },
                        unit: "minutes",
                        value: { $0.durationS.map { Double($0) / 60 } },
                        reference: nil
                    )
                }
            } else {
                notYet(pack)
            }
        }
        .padding(16)
    }

    /// The four numbers worth reading first.
    private func summary(_ pack: BatteryHealth.Pack) -> some View {
        HStack(alignment: .top, spacing: 0) {
            Hero(
                value: pack.healthPercent.map { "\($0)%" } ?? "--",
                label: "health",
                detail: pack.healthAgainstRating ? "of its rating" : "of its first charge here",
                tint: healthTint(pack.healthPercent)
            )
            Hero(
                value: pack.capacityMah.map { "\($0)" } ?? "--",
                label: "mAh now",
                detail: pack.ratedMah.map { "rated \($0)" } ?? "no rating set",
                tint: .primary
            )
            Hero(
                value: pack.equivalentCycles.map { String(format: "%.1f", $0) } ?? "--",
                label: "full cycles",
                detail: "\(pack.charges) charge\(pack.charges == 1 ? "" : "s")",
                tint: .primary
            )
            Hero(
                value: pack.resistanceMohm.map { String(format: "%.1f", $0) } ?? "--",
                label: "mohm a cell",
                detail: pack.resistanceChange.map { change in
                    change > 0 ? "up \(change)% since the start" : "down \(-change)% since the start"
                } ?? "no earlier reading",
                tint: .primary
            )
        }
    }

    /// The rest, as plain sentences rather than more numbers in boxes.
    private func details(_ pack: BatteryHealth.Pack) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(pack.shape)
                .font(.callout.weight(.medium))
            if let average = pack.averageChargeMah {
                let typical = pack.typicalCharge.map { ", typically over \($0)" } ?? ""
                Text("Puts back \(average) mAh on an average charge\(typical).")
            }
            if pack.interrupted > 0 {
                Text("\(pack.interrupted) charge\(pack.interrupted == 1 ? " was" : "s were") stopped early. Those are kept but left out of the figures above.")
            }
            if pack.totalChargeMah > 0 {
                Text("\(pack.totalChargeMah) mAh through it in total, over \(pack.charges + pack.interrupted + pack.discharges) run\(pack.charges + pack.interrupted + pack.discharges == 1 ? "" : "s").")
            }
            if pack.ratedMah == nil {
                Label(
                    "No rating set, so health is measured against the first charge on record rather than against what the pack held when new. Use Edit to set what the label says.",
                    systemImage: "info.circle"
                )
                .font(.caption)
                .foregroundStyle(.secondary)
                .padding(.top, 2)
            }
        }
        .font(.callout)
        .foregroundStyle(.secondary)
        .fixedSize(horizontal: false, vertical: true)
    }

    /// What to show before there is enough to draw.
    private func notYet(_ pack: BatteryHealth.Pack) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Label("Not enough charges yet", systemImage: "chart.xyaxis.line")
                .font(.callout.weight(.medium))
            Text("""
                Capacity is measured by dividing the charge put in by the \
                fraction of the pack it filled, so it needs charges that ran \
                to completion and covered a decent span. Short top ups cannot \
                measure it. Two full charges are enough to start a trend.
                """)
                .font(.callout)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.vertical, 8)
    }

    private var empty: some View {
        VStack(alignment: .leading, spacing: 8) {
            Label("Nothing on record yet", systemImage: "battery.0percent")
                .font(.headline)
            Text("""
                Charge a pack with the agent running and it will appear here. \
                Every run is recorded: what went in, how long it took, how far \
                apart the cells finished and what the internal resistance was.
                """)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }

    private func capacityCaption(_ pack: BatteryHealth.Pack) -> String {
        guard let now = pack.capacityMah, let first = pack.capacityFirstMah else {
            return "What each complete charge says the pack holds."
        }
        if now >= first {
            return "Holding \(now) mAh, against \(first) mAh when this record began. No measurable loss yet."
        }
        let lost = first - now
        return "Holding \(now) mAh, against \(first) mAh when this record began. That is \(lost) mAh of it gone."
    }

    private func resistanceCaption(_ pack: BatteryHealth.Pack) -> String {
        guard let change = pack.resistanceChange else {
            return "Measured at the end of each run."
        }
        if change > 15 {
            return "Up \(change)% since this record began. Rising resistance is the earliest sign of a pack ageing, and it usually moves well before capacity does."
        }
        return "Within \(abs(change))% of where this record began. Resistance climbing is the earliest sign of wear, so this is the one to watch."
    }

    /// Status colour, which here is genuinely a state and not decoration.
    private func healthTint(_ percent: Int?) -> Color {
        guard let percent else { return .primary }
        switch percent {
        case ..<70: return .red
        case ..<80: return .orange
        default: return .green
        }
    }
}

/// One big number with its label underneath.
private struct Hero: View {
    let value: String
    let label: String
    let detail: String
    let tint: Color

    var body: some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(value)
                .font(.system(size: 28, weight: .semibold, design: .rounded))
                .foregroundStyle(tint)
                .lineLimit(1)
                .minimumScaleFactor(0.6)
            Text(label)
                .font(.caption.weight(.medium))
                .foregroundStyle(.secondary)
            Text(detail)
                .font(.caption2)
                .foregroundStyle(.tertiary)
                .lineLimit(2)
                .fixedSize(horizontal: false, vertical: true)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// One measurement against time, drawn the same way every time.
///
/// Deliberately one series per chart and one axis. Two measures of different
/// scale on shared axes is the single most misleading thing a chart can do:
/// the crossing point is an artefact of the scales chosen, and it reads as a
/// finding. Four small charts say more than one clever one.
private struct Chart: View {
    let title: String
    let caption: String
    let points: [BatteryHealth.Point]
    let unit: String
    let value: (BatteryHealth.Point) -> Double?
    /// A line for the figure on the label, where there is one.
    let reference: Double?

    private var plotted: [(point: BatteryHealth.Point, value: Double)] {
        points.compactMap { point in
            value(point).map { (point, $0) }
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.headline)
                Text(caption)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            if plotted.count < 2 {
                Text("One run so far, which is a reading rather than a trend.")
                    .font(.caption)
                    .foregroundStyle(.tertiary)
                    .frame(height: 40)
            } else {
                // One series, so the title names it and no legend is needed.
                Charts.Chart {
                    ForEach(plotted, id: \.point.id) { entry in
                        LineMark(
                            x: .value("When", entry.point.date),
                            y: .value(unit, entry.value)
                        )
                        .lineStyle(StrokeStyle(lineWidth: 2))
                        .foregroundStyle(.tint)
                        .interpolationMethod(.monotone)

                        PointMark(
                            x: .value("When", entry.point.date),
                            y: .value(unit, entry.value)
                        )
                        .symbolSize(entry.point.complete ? 36 : 18)
                        .foregroundStyle(.tint)
                    }

                    if let reference {
                        RuleMark(y: .value(unit, reference))
                            .lineStyle(StrokeStyle(lineWidth: 1, dash: [4, 3]))
                            .foregroundStyle(.secondary)
                            .annotation(position: .top, alignment: .leading) {
                                Text("rated")
                                    .font(.caption2)
                                    .foregroundStyle(.secondary)
                            }
                    }
                }
                .chartYAxisLabel(unit, position: .leading)
                .chartXAxis {
                    AxisMarks(values: .automatic(desiredCount: 4)) { _ in
                        AxisGridLine().foregroundStyle(.quaternary)
                        AxisValueLabel(format: .dateTime.month(.abbreviated).day())
                    }
                }
                .chartYAxis {
                    AxisMarks { _ in
                        AxisGridLine().foregroundStyle(.quaternary)
                        AxisValueLabel()
                    }
                }
                .frame(height: 150)
            }
        }
    }
}
