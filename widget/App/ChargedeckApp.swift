import AppKit
import SwiftUI
import WidgetKit

/// Runs the `chargedeck agent` and keeps the widget in step with it.
///
/// The app exists mainly to own this process. A widget extension cannot hold
/// a Bluetooth link, and a launchd job has no way to ask for Bluetooth
/// permission: the prompt has to come from something with a window. So the
/// agent runs as a child of this app, Bluetooth access is attributed here,
/// and the answer lands in the shared container where the widget can read it.
@MainActor
final class AgentController: ObservableObject {
    @Published private(set) var running = false
    @Published private(set) var lastLine = ""
    @Published var binaryPath: String {
        didSet { UserDefaults.standard.set(binaryPath, forKey: "binaryPath") }
    }
    @Published var state: ChargerState?

    private var process: Process?
    private var watcher: DispatchSourceFileSystemObject?

    init() {
        binaryPath = UserDefaults.standard.string(forKey: "binaryPath")
            ?? AgentController.findBinary()
            ?? ""
        state = SharedStore.load()
        watch()
    }

    /// Where the agent writes, which is the one path both sides agree on.
    var statePath: String {
        SharedStore.stateURL?.path ?? "(no app group container)"
    }

    /// Look for the agent in the usual places.
    ///
    /// The bundled copy first, so a built app is self contained, then the
    /// places a developer build leaves one.
    static func findBinary() -> String? {
        if let bundled = Bundle.main.url(forResource: "chargedeck", withExtension: nil)?.path {
            return bundled
        }
        let candidates = [
            "/usr/local/bin/chargedeck",
            "/opt/homebrew/bin/chargedeck",
            NSHomeDirectory() + "/Code/chargedeck/target/release/chargedeck",
            NSHomeDirectory() + "/Code/chargedeck/target/debug/chargedeck",
        ]
        return candidates.first { FileManager.default.isExecutableFile(atPath: $0) }
    }

    func start() {
        guard !running, !binaryPath.isEmpty, let stateURL = SharedStore.stateURL else { return }
        // Make sure the container exists before the agent tries to write into
        // it. It is created lazily, and the agent is not entitled to it.
        try? FileManager.default.createDirectory(
            at: stateURL.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )

        let task = Process()
        task.executableURL = URL(fileURLWithPath: binaryPath)
        task.arguments = ["agent", "--out", stateURL.path, "--every", "60", "--name", "X1"]

        let pipe = Pipe()
        task.standardOutput = pipe
        task.standardError = pipe
        pipe.fileHandleForReading.readabilityHandler = { [weak self] handle in
            let text = String(decoding: handle.availableData, as: UTF8.self)
            guard !text.isEmpty else { return }
            Task { @MainActor in
                self?.lastLine = text.trimmingCharacters(in: .whitespacesAndNewlines)
            }
        }
        task.terminationHandler = { [weak self] _ in
            Task { @MainActor in self?.running = false }
        }

        do {
            try task.run()
            process = task
            running = true
        } catch {
            lastLine = "could not start the agent: \(error.localizedDescription)"
        }
    }

    func stop() {
        process?.terminate()
        process = nil
        running = false
    }

    func chooseBinary() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        panel.message = "Choose the chargedeck binary"
        if panel.runModal() == .OK, let url = panel.url {
            binaryPath = url.path
        }
    }

    /// Watch the shared file and push the widget forward when it changes.
    ///
    /// Without this the widget would only update on its own timeline, which
    /// WidgetKit is free to stretch. Reloading on a real change is both more
    /// current and cheaper than asking for frequent refreshes and hoping.
    private func watch() {
        guard let stateURL = SharedStore.stateURL else { return }
        try? FileManager.default.createDirectory(
            at: stateURL.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )
        if !FileManager.default.fileExists(atPath: stateURL.path) {
            FileManager.default.createFile(atPath: stateURL.path, contents: nil)
        }
        let descriptor = open(stateURL.path, O_EVTONLY)
        guard descriptor >= 0 else { return }

        let source = DispatchSource.makeFileSystemObjectSource(
            fileDescriptor: descriptor,
            eventMask: [.write, .rename, .delete, .extend],
            queue: .main
        )
        source.setEventHandler { [weak self] in
            Task { @MainActor in
                self?.state = SharedStore.load()
                WidgetCenter.shared.reloadTimelines(ofKind: "ChargedeckWidget")
            }
            // The agent replaces the file rather than writing in place, so the
            // descriptor we are watching goes stale on every update. Rearm by
            // watching the new file.
            if let self { Task { @MainActor in self.rearm(source: source, descriptor: descriptor) } }
        }
        source.setCancelHandler { close(descriptor) }
        source.resume()
        watcher = source
    }

    private func rearm(source: DispatchSourceFileSystemObject, descriptor: Int32) {
        guard source.data.contains(.rename) || source.data.contains(.delete) else { return }
        watcher?.cancel()
        watcher = nil
        watch()
    }
}

struct ContentView: View {
    @EnvironmentObject private var agent: AgentController

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("Chargedeck")
                    .font(.title2.weight(.semibold))
                Spacer()
                Circle()
                    .fill(agent.running ? Color.green : Color.secondary)
                    .frame(width: 8, height: 8)
                Text(agent.running ? "agent running" : "agent stopped")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }

            Text("The agent reads the charger every minute and leaves the answer where the widget can find it. Add the widget from the desktop widget gallery, under Chargedeck.")
                .font(.callout)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)

            GroupBox {
                VStack(alignment: .leading, spacing: 6) {
                    LabeledContent("Agent") {
                        Text(agent.binaryPath.isEmpty ? "not found" : agent.binaryPath)
                            .font(.caption.monospaced())
                            .lineLimit(1)
                            .truncationMode(.head)
                    }
                    LabeledContent("Writes to") {
                        Text(agent.statePath)
                            .font(.caption.monospaced())
                            .lineLimit(1)
                            .truncationMode(.head)
                    }
                    if !agent.lastLine.isEmpty {
                        LabeledContent("Last message") {
                            Text(agent.lastLine)
                                .font(.caption)
                                .lineLimit(2)
                        }
                    }
                }
            }

            if let state = agent.state, let channel = state.headline {
                GroupBox("Last reading") {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("ch \(channel.label)  \(channel.activity)")
                            .font(.callout.weight(.medium))
                        if let volts = channel.volts, let amps = channel.amps {
                            Text(String(format: "%.3f V at %.2f A", volts, amps))
                                .font(.callout.monospacedDigit())
                                .foregroundStyle(.secondary)
                        }
                        if !channel.cellsMv.isEmpty {
                            Text(channel.cellsMv.map { String(format: "%.3f", Double($0) / 1000) }
                                .joined(separator: "  "))
                                .font(.caption.monospacedDigit())
                                .foregroundStyle(.secondary)
                        }
                        Text("updated \(state.updated)")
                            .font(.caption)
                            .foregroundStyle(.tertiary)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }

            HStack {
                Button(agent.running ? "Stop agent" : "Start agent") {
                    agent.running ? agent.stop() : agent.start()
                }
                .keyboardShortcut(.defaultAction)
                .disabled(agent.binaryPath.isEmpty)

                Button("Choose agent...") { agent.chooseBinary() }
                Spacer()
            }
        }
        .padding(18)
        .frame(width: 460)
    }
}

@main
struct ChargedeckApp: App {
    @StateObject private var agent = AgentController()

    var body: some Scene {
        Window("Chargedeck", id: "main") {
            ContentView().environmentObject(agent)
        }
        .windowResizability(.contentSize)
    }
}
