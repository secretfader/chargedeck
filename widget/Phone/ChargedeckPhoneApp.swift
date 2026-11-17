import SwiftUI

@main
struct ChargedeckPhoneApp: App {
    @StateObject private var link = Link()

    var body: some Scene {
        WindowGroup {
            Bench(link: link)
        }
    }
}

/// What the charger is doing, and the button that names a pack.
struct Bench: View {
    @ObservedObject var link: Link
    @State private var scanning = false
    @State private var pairing = false
    @State private var asking: [Int]?
    @State private var pendingSerial: String?
    @State private var said: String?

    var body: some View {
        NavigationStack {
            Group {
                if link.isPaired {
                    bench
                } else {
                    Welcome(pairing: $pairing)
                }
            }
            .navigationTitle("Chargedeck")
            .toolbar {
                if link.isPaired {
                    ToolbarItem(placement: .topBarTrailing) {
                        Menu {
                            Button("Refresh") { Task { await link.refresh() } }
                            Button("Pair again") { pairing = true }
                            Button("Forget this Mac", role: .destructive) { link.unpair() }
                        } label: {
                            Image(systemName: "ellipsis.circle")
                        }
                    }
                }
            }
        }
        .sheet(isPresented: $scanning) {
            ScanSheet(title: "Scan a battery") { code in
                scanning = false
                Task { await name(code, channel: nil) }
            }
        }
        .sheet(isPresented: $pairing) {
            ScanSheet(title: "Scan the code on your Mac") { code in
                pairing = false
                if let wrong = link.pair(with: code) {
                    said = wrong
                } else {
                    said = "Paired. Looking for the Mac."
                }
            }
        }
        .confirmationDialog(
            "Both channels just started, so nothing here can tell which this is.",
            isPresented: Binding(get: { asking != nil }, set: { if !$0 { asking = nil } }),
            titleVisibility: .visible
        ) {
            ForEach(asking ?? [], id: \.self) { channel in
                Button("Channel \(label(channel))") {
                    let serial = pendingSerial
                    asking = nil
                    if let serial { Task { await name(serial, channel: channel) } }
                }
            }
            Button("Cancel", role: .cancel) { asking = nil }
        }
        .alert(
            said ?? "",
            isPresented: Binding(get: { said != nil }, set: { if !$0 { said = nil } })
        ) {
            Button("OK") { said = nil }
        }
        .task {
            await link.refresh()
        }
    }

    private var bench: some View {
        ScrollView {
            VStack(spacing: 14) {
                Standing(standing: link.standing)

                if let state = link.state, !state.channels.isEmpty {
                    ForEach(state.channels) { channel in
                        ChannelCard(channel: channel)
                    }
                } else {
                    ContentUnavailableView(
                        "No reading",
                        systemImage: "bolt.slash",
                        description: Text("The Mac has not heard from the charger.")
                    )
                    .frame(height: 220)
                }

                Button {
                    scanning = true
                } label: {
                    Label("Scan a battery", systemImage: "qrcode.viewfinder")
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)

                if let last = link.lastScan {
                    Text("Last scanned \(last)")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            .padding()
        }
        .refreshable { await link.refresh() }
    }

    /// Send a scanned serial, and deal with the one answer that needs a person.
    private func name(_ serial: String, channel: Int?) async {
        switch await link.bind(serial: serial, channel: channel) {
        case let .attached(name, channel, fresh):
            said = fresh
                ? "\(name) is on channel \(label(channel)). That serial is new, so it has a pack of its own now."
                : "\(name) is on channel \(label(channel))."
        case let .waiting(name, fresh):
            said = fresh
                ? "Nothing is running. \(name) will claim the next charge, and that serial is new."
                : "Nothing is running. \(name) will claim the next charge."
        case let .ambiguous(channels):
            pendingSerial = serial
            asking = channels
        case let .failed(why):
            said = why
        }
    }

    private func label(_ channel: Int) -> String {
        switch channel {
        case 1: "A"
        case 2: "B"
        default: String(channel)
        }
    }
}

/// Before anything is paired.
struct Welcome: View {
    @Binding var pairing: Bool

    var body: some View {
        VStack(spacing: 16) {
            Image(systemName: "bolt.horizontal.circle")
                .font(.system(size: 52))
                .foregroundStyle(.tint)
            Text("Pair with your Mac")
                .font(.title2.weight(.semibold))
            Text("""
                On the Mac, open Chargedeck from the menu bar and choose Pair \
                phone. Scan the code it shows.
                """)
                .font(.callout)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .padding(.horizontal, 32)

            Button {
                pairing = true
            } label: {
                Label("Scan the pairing code", systemImage: "qrcode.viewfinder")
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.large)
        }
        .padding()
    }
}

/// Where the connection stands, in one line.
struct Standing: View {
    let standing: Link.Standing

    var body: some View {
        HStack(spacing: 6) {
            Image(systemName: symbol)
                .foregroundStyle(tint)
            Text(words)
                .font(.caption)
                .foregroundStyle(.secondary)
            Spacer()
        }
    }

    private var symbol: String {
        switch standing {
        case .ready: "checkmark.circle.fill"
        case .looking: "antenna.radiowaves.left.and.right"
        case .unreachable: "exclamationmark.triangle.fill"
        case .unpaired: "questionmark.circle"
        }
    }

    private var tint: Color {
        switch standing {
        case .ready: .green
        case .looking: .secondary
        case .unreachable: .orange
        case .unpaired: .secondary
        }
    }

    private var words: String {
        switch standing {
        case let .ready(host): "Connected to \(host)"
        case .looking: "Looking for your Mac"
        case let .unreachable(why): why
        case .unpaired: "Not paired"
        }
    }
}

/// One channel, as the phone shows it.
struct ChannelCard: View {
    let channel: ChargerState.Channel

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Text(channel.label)
                    .font(.headline)
                if let pack = channel.packName, !pack.isEmpty {
                    Text(pack)
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                Spacer()
                StatusPill(activity: channel.activity)
            }

            HStack(alignment: .firstTextBaseline, spacing: 4) {
                Text(channel.socPercent.map { "\($0)" } ?? "--")
                    .font(.system(size: 40, weight: .semibold, design: .rounded))
                Text("%")
                    .font(.title3)
                    .foregroundStyle(.secondary)
                Spacer()
                VStack(alignment: .trailing, spacing: 2) {
                    Text(channel.volts.map { String(format: "%.2f V", $0) } ?? "--")
                    Text(channel.amps.map { String(format: "%.2f A", $0) } ?? "--")
                        .foregroundStyle(.secondary)
                }
                .font(.callout.monospacedDigit())
            }

            HStack {
                Label(channel.clock ?? "--", systemImage: "clock")
                Spacer()
                if let left = channel.remainingPhrase {
                    Label(left, systemImage: "hourglass")
                        .foregroundStyle(channel.etaMeasured == true ? .secondary : .tertiary)
                }
            }
            .font(.caption)
            .foregroundStyle(.secondary)
        }
        .padding(14)
        .background(.quaternary.opacity(0.4), in: RoundedRectangle(cornerRadius: 14))
    }
}

/// A camera in a sheet, with a way out.
struct ScanSheet: View {
    let title: String
    let found: (String) -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            Scanner(found: found)
                .ignoresSafeArea(edges: .bottom)
                .navigationTitle(title)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .topBarLeading) {
                        Button("Cancel") { dismiss() }
                    }
                }
        }
    }
}
