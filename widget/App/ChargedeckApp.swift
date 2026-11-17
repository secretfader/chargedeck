import AppKit
import ServiceManagement
import SwiftUI
import WidgetKit

/// Runs the `chargedeck agent` and keeps the widget in step with it.
///
/// The app exists mainly to own this process. A widget extension cannot hold
/// a Bluetooth link, and a launchd job has no way to ask for Bluetooth
/// permission: the prompt has to come from something with a window. So the
/// agent runs as a child of this app, Bluetooth access is attributed here,
/// and the answer lands in the shared container where the widget reads it.
@MainActor
final class AgentController: ObservableObject {
    /// One instance, reachable from the AppDelegate.
    ///
    /// The settings window is opened by the delegate, from a relaunch or a
    /// click on the widget, and at that moment there is no scene tree to pass
    /// the controller down through.
    static let shared = AgentController()

    @Published private(set) var running = false
    @Published private(set) var lastLine = ""
    @Published var state: ChargerState?
    /// What the record says about the packs, as of the last time it was read.
    @Published var health: BatteryHealth?

    /// Where the agent binary is. Bundled by default.
    @Published var binaryPath: String {
        didSet { UserDefaults.standard.set(binaryPath, forKey: "binaryPath") }
    }

    /// Seconds between readings. Changing it restarts the agent.
    @Published var interval: Int {
        didSet {
            UserDefaults.standard.set(interval, forKey: "interval")
            restartIfRunning()
        }
    }

    /// What the owner calls this charger, shown in the menu and the widget.
    @Published var displayName: String {
        didSet {
            SharedStore.displayName = displayName
            // The widget reads this from the shared defaults, so it has to be
            // told, or the name only changes where the app can see it.
            WidgetCenter.shared.reloadTimelines(ofKind: "ChargedeckWidget")
        }
    }

    /// Which port the agent serves the record on, for a phone to reach.
    ///
    /// Zero turns it off. Off is the right default for anyone who never
    /// wants a phone involved, since the alternative is opening a port on
    /// the home network for a feature they are not using.
    @Published var servePort: Int {
        didSet {
            UserDefaults.standard.set(servePort, forKey: "servePort")
            restartIfRunning()
        }
    }

    /// How the agent should treat the Bluetooth link.
    ///
    /// The charger announces every connect and disconnect on its own screen,
    /// so this is as much about whether the thing on the bench is flashing
    /// messages all day as it is about the phone app.
    @Published var connectMode: String {
        didSet {
            UserDefaults.standard.set(connectMode, forKey: "connectMode")
            restartIfRunning()
        }
    }

    /// Start the agent as soon as the app launches.
    @Published var autoStart: Bool {
        didSet { UserDefaults.standard.set(autoStart, forKey: "autoStart") }
    }

    private var process: Process?
    private var watcher: DispatchSourceFileSystemObject?
    private var poll: Timer?
    /// The Bonjour advertisement, so a phone can find this without being
    /// told an address that changes every time the router feels like it.
    private var service: NetService?
    /// Whether the agent is meant to be running.
    ///
    /// Not the same question as whether it is. This is what the owner asked
    /// for; `running` is what is true. The gap between them is an agent that
    /// died, which is the one case worth acting on.
    private var shouldRun = false
    /// When the agent was last started, so a crash cannot be restarted in a
    /// tight loop.
    private var lastStart: Date?

    init() {
        let defaults = UserDefaults.standard
        binaryPath = defaults.string(forKey: "binaryPath")
            ?? AgentController.findBinary()
            ?? ""
        interval = defaults.object(forKey: "interval") as? Int ?? 60
        displayName = SharedStore.displayName ?? ""
        autoStart = defaults.object(forKey: "autoStart") as? Bool ?? true
        connectMode = defaults.string(forKey: "connectMode") ?? "auto"
        servePort = defaults.object(forKey: "servePort") as? Int ?? 0
        state = SharedStore.load()
        health = SharedStore.loadHealth()
        watch()
        pollState()
        syncLoginItem()
        if autoStart { start() }
    }

    /// Re-read the state file on a timer.
    ///
    /// Belt and braces alongside the file watcher, which depends on the
    /// descriptor being re-opened every time the agent replaces the file.
    /// Reading a small JSON file every few seconds costs nothing measurable,
    /// and a menu bar that is a few seconds stale is still right, where one
    /// frozen at whatever was true when the app launched is not.
    ///
    /// Added to the common run loop modes so it keeps firing while a menu is
    /// open, which is exactly when somebody is looking at it.
    private func pollState() {
        let timer = Timer(timeInterval: 5, repeats: true) { [weak self] _ in
            Task { @MainActor in
                self?.reload()
                self?.superviseAgent()
            }
        }
        RunLoop.main.add(timer, forMode: .common)
        poll = timer
    }

    /// Where the agent writes, which is the one path both sides agree on.
    var statePath: String {
        SharedStore.stateURL?.path ?? "(no app group container)"
    }

    /// Where the owner's answer about opening at login is kept.
    private static let loginKey = "opensAtLogin"

    /// Whether the app is currently registered to open at login.
    ///
    /// Asked of the system rather than of the preference, because the system
    /// is the one that decides and the two can disagree.
    var opensAtLogin: Bool {
        SMAppService.mainApp.status == .enabled
    }

    func setOpensAtLogin(_ wanted: Bool) {
        UserDefaults.standard.set(wanted, forKey: Self.loginKey)
        do {
            if wanted {
                try SMAppService.mainApp.register()
            } else {
                try SMAppService.mainApp.unregister()
            }
            objectWillChange.send()
        } catch {
            lastLine = "could not change the login item: \(error.localizedDescription)"
        }
    }

    /// Make the login item match what the owner asked for, at every launch.
    ///
    /// Not only when the switch is used, because the registration does not
    /// survive the app being replaced. Installing deletes the bundle and
    /// writes a new one, so a registration made against the old bundle is
    /// left pointing at something that is no longer there, and the app
    /// quietly stops opening at login. Re-asserting it on each launch costs
    /// nothing when it is already right.
    ///
    /// The default is on. A charger logger that stops the moment the machine
    /// reboots has lost exactly the charges nobody was watching, which is a
    /// whole night of them after an overnight update.
    private func syncLoginItem() {
        let defaults = UserDefaults.standard
        let wanted = defaults.object(forKey: Self.loginKey) as? Bool ?? true
        defaults.set(wanted, forKey: Self.loginKey)
        // An explicit no is respected. Only absence means "not asked yet".
        guard wanted, SMAppService.mainApp.status != .enabled else { return }
        do {
            try SMAppService.mainApp.register()
        } catch {
            lastLine = "could not set up opening at login: \(error.localizedDescription)"
        }
    }

    /// Look for the agent in the usual places.
    ///
    /// The bundled copy first, so an installed app is self contained, then the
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
        // Make sure the container exists before the agent writes into it. It
        // is created lazily, and the agent is not entitled to it.
        try? FileManager.default.createDirectory(
            at: stateURL.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )

        let task = Process()
        task.executableURL = URL(fileURLWithPath: binaryPath)
        // No name filter. The agent picks the charger out of a scan itself,
        // ranking by how well a name matches and then by signal strength, so
        // this is not something the owner should have to know or type.
        var arguments = [
            "agent",
            "--out", stateURL.path,
            "--every", String(interval),
            "--connect", connectMode,
        ]
        if servePort > 0 {
            arguments += ["--serve", String(servePort)]
        }
        task.arguments = arguments

        let pipe = Pipe()
        task.standardOutput = pipe
        task.standardError = pipe
        pipe.fileHandleForReading.readabilityHandler = { [weak self] handle in
            let data = handle.availableData
            // Empty means the far end closed. A readability handler left in
            // place after that is called again immediately, forever, which
            // is a busy loop on a background queue that nothing ever stops.
            guard !data.isEmpty else {
                handle.readabilityHandler = nil
                return
            }
            let text = String(decoding: data, as: UTF8.self)
                .trimmingCharacters(in: .whitespacesAndNewlines)
            guard !text.isEmpty else { return }
            Task { @MainActor in self?.lastLine = text }
        }
        task.terminationHandler = { [weak self] _ in
            pipe.fileHandleForReading.readabilityHandler = nil
            Task { @MainActor in self?.running = false }
        }

        do {
            try task.run()
            process = task
            running = true
            shouldRun = true
            lastStart = Date()
            advertise()
        } catch {
            lastLine = "could not start the agent: \(error.localizedDescription)"
        }
    }

    /// Tell the network this Mac is serving the record.
    ///
    /// Bonjour rather than a typed in address, because a home network hands
    /// out a different one whenever it pleases and nobody should have to go
    /// looking for it. The phone browses for the service and finds whichever
    /// machine is running the agent.
    private func advertise() {
        service?.stop()
        service = nil
        guard servePort > 0 else { return }

        let published = NetService(
            domain: "local.",
            type: "_chargedeck._tcp.",
            name: Host.current().localizedName ?? "Chargedeck",
            port: Int32(servePort)
        )
        published.publish()
        service = published
    }

    /// The token a phone must present, which the agent writes beside the
    /// record the first time it serves.
    var pairingToken: String? {
        guard let history = SharedStore.historyURL else { return nil }
        let token = try? String(contentsOf: history.appendingPathComponent("token"), encoding: .utf8)
        let trimmed = token?.trimmingCharacters(in: .whitespacesAndNewlines)
        return (trimmed?.isEmpty == false) ? trimmed : nil
    }

    /// Start the agent again if it has died and was meant to be running.
    ///
    /// The agent is a separate process and it can go: killed, crashed, or
    /// stopped by something else. Nothing noticed before, so the widget went
    /// on showing the last reading until it aged into "stale", and a charge
    /// running through that window was never recorded. Checking costs one
    /// comparison on a timer that already runs.
    ///
    /// An agent stopped on purpose stays stopped, which is what `shouldRun`
    /// is for, and a restart is not attempted twice inside half a minute, so
    /// an agent that cannot start does not spin.
    private func superviseAgent() {
        guard shouldRun, !running else { return }
        if let lastStart, Date().timeIntervalSince(lastStart) < 30 { return }
        lastLine = "the agent stopped on its own, starting it again"
        start()
    }

    func stop() {
        shouldRun = false
        service?.stop()
        service = nil
        if let pipe = process?.standardOutput as? Pipe {
            pipe.fileHandleForReading.readabilityHandler = nil
        }
        process?.terminate()
        process = nil
        running = false
    }

    func toggle() {
        running ? stop() : start()
    }

    /// Apply a settings change without the user having to think about it.
    private func restartIfRunning() {
        guard running else { return }
        stop()
        // The old process needs a moment to let go of the radio, or the new
        // one starts a scan while the previous connection is still tearing
        // down and simply fails to find the charger.
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.0) { [weak self] in
            self?.start()
        }
    }

    func chooseBinary() {
        NSApp.activate(ignoringOtherApps: true)
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        panel.message = "Choose the chargedeck binary"
        if panel.runModal() == .OK, let url = panel.url {
            binaryPath = url.path
            restartIfRunning()
        }
    }

    func revealStateFile() {
        guard let stateURL = SharedStore.stateURL else { return }
        NSWorkspace.shared.activateFileViewerSelecting([stateURL])
    }

    /// Re-read the file now.
    ///
    /// Called whenever anything is about to show the state, because the file
    /// watcher below cannot be relied on. Reading a small JSON file is cheap
    /// and certain, and certain beats clever here.
    func reload() {
        let before = AgentController.headline(state)
        state = SharedStore.load()
        // Push the widget forward when something actually changed, rather
        // than on every poll. A channel starting is news the widget should
        // not sit on for its own timeline interval, which is a minute; a
        // current that moved by a milliamp is not, and nudging on that would
        // spend the reload budget WidgetKit allows for no visible gain.
        //
        // This is deliberately belt and braces alongside the file watcher.
        // The agent replaces the state file rather than writing in place, so
        // the watcher has to re-arm on every update, and a widget that
        // freezes the first time that path breaks is worse than one nudged
        // twice.
        if before != AgentController.headline(state) {
            WidgetCenter.shared.reloadTimelines(ofKind: "ChargedeckWidget")
        }
    }

    /// What each channel is doing, reduced to what a widget would redraw for.
    private static func headline(_ state: ChargerState?) -> [String] {
        guard let state else { return [] }
        return state.channels
            .map { "\($0.index):\($0.activity):\($0.cells > 0)" }
            .sorted()
    }

    /// Re-read the computed health figures.
    ///
    /// Kept apart from [`reload`] because the two change at very different
    /// rates. The reading moves every minute; the figures only move when a
    /// run ends, which is a few times a day at most.
    func reloadHealth() {
        health = SharedStore.loadHealth()
    }

    /// Run a chargedeck subcommand that edits the record, and reload.
    ///
    /// The app does not write the record itself. One process owning those
    /// files keeps the append only scheme honest, and the agent binary is
    /// already bundled, so asking it to make the change is both simpler and
    /// safer than teaching this side the format.
    @discardableResult
    func runTool(_ arguments: [String]) -> Bool {
        guard !binaryPath.isEmpty, let stateURL = SharedStore.stateURL else { return false }
        let task = Process()
        task.executableURL = URL(fileURLWithPath: binaryPath)
        task.arguments = arguments + ["--out", stateURL.path]

        let pipe = Pipe()
        task.standardOutput = pipe
        task.standardError = pipe
        do {
            try task.run()
            task.waitUntilExit()
            let text = String(decoding: pipe.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
                .trimmingCharacters(in: .whitespacesAndNewlines)
            if !text.isEmpty { lastLine = text }
            reloadHealth()
            return task.terminationStatus == 0
        } catch {
            lastLine = "could not run chargedeck: \(error.localizedDescription)"
            return false
        }
    }

    /// Call a pack something else.
    func renamePack(_ id: String, to name: String) {
        let trimmed = name.trimmingCharacters(in: .whitespaces)
        guard !trimmed.isEmpty else { return }
        runTool(["pack", "name", id, trimmed])
    }

    /// Record what the label on a pack says it holds.
    func ratePack(_ id: String, mah: Int) {
        runTool(["pack", "rate", id, String(max(0, mah))])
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
            let events = source.data
            Task { @MainActor in
                guard let self else { return }
                self.state = SharedStore.load()
                WidgetCenter.shared.reloadTimelines(ofKind: "ChargedeckWidget")
                // The agent replaces the file rather than writing in place, so
                // the descriptor goes stale on every update. Watch the new
                // file, or this fires once and then never again.
                if events.contains(.rename) || events.contains(.delete) {
                    self.watcher?.cancel()
                    self.watcher = nil
                    self.watch()
                }
            }
        }
        source.setCancelHandler { close(descriptor) }
        source.resume()
        watcher = source
    }
}

/// What the menu bar itself shows.
///
/// A charger is usually doing nothing, and a menu bar item that shouts during
/// the ninety nine percent of the day when nothing is happening is one the
/// owner turns off. So this is a bare icon when idle, and grows a percentage
/// only while something is actually charging.
struct MenuBarLabel: View {
    let running: Bool
    /// The reading to draw, pushed in by the controller's own poll.
    ///
    /// Emphatically not a `TimelineView`. One of those here wedges the whole
    /// app: the menu bar host answers a timeline's request to be updated by
    /// rebuilding the status item, which asks to be updated again, and with
    /// `.periodic(from: .now, ...)` the next tick is always already due
    /// because `.now` moves with every pass. The loop runs synchronously
    /// inside `applicationWillFinishLaunching`, so the app never finishes
    /// launching, never starts its run loop, and sits at a hundred per cent
    /// of a core forever. Everything that looked separately broken, the
    /// timers, the file watcher, the termination handler and the widget's
    /// click never opening a window, was this one loop.
    let state: ChargerState?

    var body: some View {
        content(for: state)
    }

    @ViewBuilder
    private func content(for state: ChargerState?) -> some View {
        let channel = state?.busyChannels.first
        HStack(spacing: 3) {
            Image(systemName: symbol(state: state, channel: channel))
            if let channel, let percent = channel.socPercent {
                // Named, because a bare percentage on a dual charger does not
                // say which half of it is being talked about.
                Text("\(channel.label) \(percent)%")
                    .font(.system(size: 11, weight: .medium).monospacedDigit())
            }
        }
    }

    private func symbol(state: ChargerState?, channel: ChargerState.Channel?) -> String {
        guard running else { return "bolt.slash" }
        guard let state, !state.isStale() else { return "bolt.badge.clock" }
        guard let channel else { return "bolt" }
        return StatusInk.symbol(for: channel.activity)
    }
}

/// One channel, summarised for the dropdown.
///
/// Every channel gets the same rows in the same order, whether or not it has
/// anything to report. Rows that appear and disappear per channel make the two
/// halves of a dual charger impossible to compare, and make the whole menu
/// jump about as one of them starts or finishes.
struct ChannelRow: View {
    let channel: ChargerState.Channel

    private var volts: String {
        channel.volts.map { String(format: "%.3f V", $0) } ?? "--"
    }
    private var amps: String {
        channel.amps.map { String(format: "%.2f A", $0) } ?? "--"
    }
    private var cells: String {
        channel.cells > 0 ? "\(channel.cells)S" : "--"
    }
    private var spread: String {
        channel.spreadMv.map { "\($0) mV" } ?? "--"
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: 6) {
                Text(channel.label)
                    .font(.callout.weight(.semibold))
                if let pack = channel.packName, !pack.isEmpty {
                    Text(pack)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
                StatusPill(activity: channel.activity)
                Spacer(minLength: 0)
                Text(channel.socPercent.map { "\($0)%" } ?? "--")
                    .font(.callout.monospacedDigit())
                    .foregroundStyle(.secondary)
            }
            Text("\(volts) at \(amps), \(cells)")
                .font(.caption.monospacedDigit())
                .foregroundStyle(.secondary)
            Text("spread \(spread), \(channel.clock ?? "--")")
                .font(.caption.monospacedDigit())
                .foregroundStyle(.tertiary)
            // The estimate, with where it came from attached. "Twenty six
            // minutes, from nine past charges" and "twenty six minutes, from
            // the climb rate" deserve different amounts of trust, and a line
            // that showed them identically would be quietly misleading.
            if let left = channel.remainingPhrase {
                Text(channel.etaBasis.map { "\(left), \($0)" } ?? left)
                    .font(.caption)
                    .foregroundStyle(channel.etaMeasured == true ? .secondary : .tertiary)
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
            }
        }
    }
}

/// The dropdown: what the charger is doing, then the settings.
struct MenuContent: View {
    @ObservedObject var agent: AgentController
    /// Straight from the defaults, and deliberately not from the controller.
    /// See the note on the same key in `ChargedeckApp`.
    @AppStorage("showMenuBarIcon") private var showMenuBarIcon = true
    /// In the window there is room, and nothing to collapse for.
    var alwaysShowSettings = false
    @State private var showingSettings = false

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            header

            Divider()

            if let state = agent.state, !state.channels.isEmpty, state.ok {
                ForEach(state.channels) { channel in
                    ChannelRow(channel: channel)
                }
                if let input = state.input, let volts = input.voltageMv {
                    Text(String(format: "Supply %.2f V", Double(volts) / 1000))
                        .font(.caption)
                        .foregroundStyle(.tertiary)
                }
                if state.isStale() {
                    Label("This reading is over three minutes old.", systemImage: "clock.badge.exclamationmark")
                        .font(.caption)
                        .foregroundStyle(.orange)
                }
            } else {
                Text(agent.state?.error ?? "No reading yet.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            Divider()

            Toggle(isOn: Binding(get: { agent.running }, set: { _ in agent.toggle() })) {
                Text(agent.running ? "Agent running" : "Agent stopped")
            }
            .toggleStyle(.switch)
            .controlSize(.small)

            if alwaysShowSettings {
                settings
            } else {
                DisclosureGroup("Settings", isExpanded: $showingSettings) {
                    settings
                }
                .font(.callout)
            }

            Divider()

            HStack {
                Button("Quit") { NSApplication.shared.terminate(nil) }
                    .controlSize(.small)
                Spacer()
                Button("Battery health") {
                    Windows.showHealth()
                }
                .controlSize(.small)
                Button("Pair phone") {
                    Windows.showPairing()
                }
                .controlSize(.small)
                if !alwaysShowSettings {
                    Button("Open window") {
                        Windows.showSettings()
                    }
                    .controlSize(.small)
                }
            }
        }
        .padding(14)
        .frame(width: 320)
        // Read once when the menu opens. Deliberately no timer here: a
        // `Timer.publish(...).autoconnect()` built inside a body makes a new
        // publisher on every pass, `onReceive` resubscribes to it, the
        // handler changes published state, and that schedules another pass.
        // The result is a view that rebuilds as fast as the machine can go
        // and an app that sits at a hundred per cent of a core. The
        // controller owns one timer instead, outside any view.
        .onAppear { agent.reload() }
    }

    private var header: some View {
        HStack(spacing: 6) {
            Image(systemName: "bolt.horizontal.circle.fill")
                .foregroundStyle(.tint)
            VStack(alignment: .leading, spacing: 0) {
                Text(SharedStore.title(for: agent.state))
                    .font(.headline)
                if let device = agent.state?.device {
                    Text("firmware \(device.firmware), \(device.channels) channels")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            Spacer(minLength: 0)
        }
    }

    /// What the chosen Bluetooth mode costs, in a sentence.
    private var connectionHelp: String {
        switch agent.connectMode {
        case "hold":
            return "The link stays up, so the charger never announces Bluetooth. Your phone app will not be able to connect at all while the agent runs."
        case "sample":
            return "Lets go after every reading, so your phone app can connect in the gaps. The charger announces a connect and a disconnect each time."
        default:
            return "Stays connected while something is charging, so the charger stays quiet when it matters, and lets go when both channels are idle so your phone app can connect."
        }
    }

    private var settings: some View {
        VStack(alignment: .leading, spacing: 10) {
            VStack(alignment: .leading, spacing: 3) {
                Text("Bluetooth")
                    .font(.caption)
                Picker("", selection: $agent.connectMode) {
                    Text("Hold while charging").tag("auto")
                    Text("Always connected").tag("hold")
                    Text("Reconnect each reading").tag("sample")
                }
                .labelsHidden()
                .pickerStyle(.menu)
                .controlSize(.small)
                Text(connectionHelp)
                    .font(.caption2)
                    .foregroundStyle(.tertiary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            VStack(alignment: .leading, spacing: 3) {
                HStack {
                    Text("Read every")
                    Spacer()
                    Text("\(agent.interval)s")
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                }
                .font(.caption)
                Slider(
                    value: Binding(
                        get: { Double(agent.interval) },
                        set: { agent.interval = Int($0) }
                    ),
                    in: 10...300,
                    step: 10
                )
                Text("How often to ask the charger for a reading.")
                    .font(.caption2)
                    .foregroundStyle(.tertiary)
            }

            VStack(alignment: .leading, spacing: 3) {
                Text("Name")
                    .font(.caption)
                TextField(agent.state?.name ?? "Charger", text: $agent.displayName)
                    .textFieldStyle(.roundedBorder)
                    .controlSize(.small)
                Text("Shown in the menu and on the widget. Leave it empty to use the name the charger advertises.")
                    .font(.caption2)
                    .foregroundStyle(.tertiary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            Toggle("Start reading when the app opens", isOn: $agent.autoStart)
                .font(.caption)
                .controlSize(.small)

            Toggle("Show an icon in the menu bar", isOn: $showMenuBarIcon)
                .font(.caption)
                .controlSize(.small)
            Text("With it off, open Chargedeck from Applications or click the widget to get back here.")
                .font(.caption2)
                .foregroundStyle(.tertiary)
                .fixedSize(horizontal: false, vertical: true)

            Toggle(
                "Open Chargedeck at login",
                isOn: Binding(
                    get: { agent.opensAtLogin },
                    set: { agent.setOpensAtLogin($0) }
                )
            )
            .font(.caption)
            .controlSize(.small)

            VStack(alignment: .leading, spacing: 3) {
                Text("Agent")
                    .font(.caption)
                HStack {
                    Text(agent.binaryPath.isEmpty ? "not found" : agent.binaryPath)
                        .font(.caption2.monospaced())
                        .lineLimit(1)
                        .truncationMode(.head)
                        .foregroundStyle(.secondary)
                    Spacer(minLength: 6)
                    Button("Choose...") { agent.chooseBinary() }
                        .controlSize(.mini)
                }
            }

            Button("Show the state file") { agent.revealStateFile() }
                .controlSize(.mini)

            if !agent.lastLine.isEmpty {
                Text(agent.lastLine)
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .lineLimit(3)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(.top, 6)
    }
}

@main
struct ChargedeckApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    @StateObject private var agent = AgentController.shared

    /// Whether to put an icon in the menu bar.
    ///
    /// Off is a real choice, not a hidden state. On a laptop with a notch the
    /// menu bar runs out of room and the icon is simply never drawn, so the
    /// app cannot depend on it being the way in.
    ///
    /// This must be `@AppStorage` and must not be a property of the
    /// controller. `isInserted` is a two way binding and SwiftUI writes to
    /// it. When it was backed by an `@Published` whose `didSet` wrote to the
    /// defaults, that write published a change, which invalidated the scene,
    /// which reconfigured the menu bar item, which wrote the binding again.
    /// The app spun at a hundred per cent of a core and its run loop never
    /// got a turn, so nothing timed, scheduled or delivered by the system
    /// ever ran: no timers, no file watcher, no termination handler, and no
    /// window when the widget was clicked.
    @AppStorage("showMenuBarIcon") private var showMenuBarIcon = true

    var body: some Scene {
        MenuBarExtra(isInserted: $showMenuBarIcon) {
            MenuContent(agent: agent)
        } label: {
            MenuBarLabel(running: agent.running, state: agent.state)
        }
        .menuBarExtraStyle(.window)
    }
}
