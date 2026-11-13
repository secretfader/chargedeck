import AppKit
import SwiftUI

/// The settings and status window.
///
/// This exists because the menu bar cannot be relied on. On a laptop with a
/// notch the bar fills up and a new icon is simply never drawn, so an app
/// whose only entry point is a menu bar item becomes unreachable. Opening the
/// app again, or clicking the widget, brings this up instead.
struct SettingsWindow: View {
    @ObservedObject var agent: AgentController

    var body: some View {
        ScrollView {
            MenuContent(agent: agent, alwaysShowSettings: true)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .frame(width: 360, height: 560)
    }
}

/// Owns the window, because SwiftUI's scene tree cannot be driven from a
/// relaunch or a URL in an app with no Dock icon.
@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    private var window: NSWindow?
    private var healthWindow: NSWindow?

    /// Take over the `chargedeck://` URL, which SwiftUI otherwise swallows.
    ///
    /// SwiftUI installs its own handler for the open-URL Apple Event and
    /// routes it to `onOpenURL` on a scene. A `MenuBarExtra` has no view that
    /// is reliably alive to receive that, so the URL went nowhere and the
    /// widget's click opened nothing. Claiming the event directly is the only
    /// way for an app with no ordinary window to answer it.
    ///
    /// Claimed twice because SwiftUI installs its own handler after this
    /// point and silently replaces whatever was there.
    func applicationWillFinishLaunching(_ notification: Notification) {
        claimURLs()
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { [weak self] in
            self?.claimURLs()
        }
    }

    private func claimURLs() {
        NSAppleEventManager.shared().setEventHandler(
            self,
            andSelector: #selector(handleAppleEventURL(_:reply:)),
            forEventClass: AEEventClass(kInternetEventClass),
            andEventID: AEEventID(kAEGetURL)
        )
    }

    @objc func handleAppleEventURL(_ event: NSAppleEventDescriptor, reply: NSAppleEventDescriptor) {
        let text = event.paramDescriptor(forKeyword: keyDirectObject)?.stringValue ?? ""
        if text.lowercased().contains("health") {
            showHealth()
        } else {
            showSettings()
        }
    }

    /// Opening the app again should show the window rather than do nothing.
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows: Bool) -> Bool {
        showSettings()
        return true
    }

    /// The widget opens `chargedeck://` when clicked.
    ///
    /// `chargedeck://health` goes straight to the battery health window,
    /// which is the one place in this app worth linking to directly.
    func application(_ application: NSApplication, open urls: [URL]) {
        if urls.contains(where: { $0.host()?.lowercased() == "health" }) {
            showHealth()
        } else {
            showSettings()
        }
    }

    func showSettings() {
        if window == nil {
            let hosting = NSHostingController(
                rootView: SettingsWindow(agent: AgentController.shared)
            )
            let created = NSWindow(contentViewController: hosting)
            created.title = "Chargedeck"
            created.styleMask = [.titled, .closable, .miniaturizable]
            created.isReleasedWhenClosed = false
            created.center()
            window = created
        }
        // An app with no Dock icon is not frontmost by default, so the window
        // would open behind whatever the person is looking at.
        NSApp.activate(ignoringOtherApps: true)
        window?.makeKeyAndOrderFront(nil)
    }

    /// The deeper look at a pack, in a window of its own.
    ///
    /// Separate from the settings window rather than another tab in it,
    /// because it is a different job: the settings window is opened once and
    /// forgotten, where this is something a person sits and reads, resizes,
    /// and leaves open beside the bench.
    func showHealth() {
        AgentController.shared.reloadHealth()
        if healthWindow == nil {
            let hosting = NSHostingController(
                rootView: HealthWindow(agent: AgentController.shared)
            )
            let created = NSWindow(contentViewController: hosting)
            created.title = "Battery Health"
            created.styleMask = [.titled, .closable, .miniaturizable, .resizable]
            created.isReleasedWhenClosed = false
            created.setContentSize(NSSize(width: 640, height: 640))
            created.center()
            healthWindow = created
        }
        NSApp.activate(ignoringOtherApps: true)
        healthWindow?.makeKeyAndOrderFront(nil)
    }
}
