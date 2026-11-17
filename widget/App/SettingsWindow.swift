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

/// Owns the app's windows.
///
/// Deliberately not the app delegate. Reaching one of those from a view means
/// `NSApp.delegate as? AppDelegate`, and that cast does not work: with
/// `@NSApplicationDelegateAdaptor` SwiftUI installs a delegate of its own and
/// forwards the calls on to yours, so `NSApp.delegate` is SwiftUI's object.
/// The cast fails, optional chaining swallows it, and every button written
/// that way does nothing at all when clicked, with no error anywhere.
///
/// Windows live here instead, reachable by name from anywhere, so a button
/// and a URL run the same code and neither has to find anything first.
@MainActor
enum Windows {
    private static var settings: NSWindow?
    private static var health: NSWindow?
    private static var pairing: NSWindow?

    /// Show the settings and status window, making it the first time.
    static func showSettings() {
        AgentController.shared.reload()
        if settings == nil {
            settings = make(
                titled: "Chargedeck",
                view: SettingsWindow(agent: AgentController.shared),
                resizable: false,
                size: nil
            )
        }
        present(settings)
    }

    /// The deeper look at a pack, in a window of its own.
    ///
    /// Separate from the settings window rather than another tab in it,
    /// because it is a different job: the settings window is opened once and
    /// forgotten, where this is something a person sits and reads, resizes,
    /// and leaves open beside the bench.
    static func showHealth() {
        AgentController.shared.reloadHealth()
        if health == nil {
            health = make(
                titled: "Battery Health",
                view: HealthWindow(agent: AgentController.shared),
                resizable: true,
                size: NSSize(width: 640, height: 640)
            )
        }
        present(health)
    }

    /// Showing a phone how to reach this Mac.
    static func showPairing() {
        if pairing == nil {
            pairing = make(
                titled: "Pair a Phone",
                view: PairingWindow(agent: AgentController.shared),
                resizable: false,
                size: nil
            )
        }
        present(pairing)
    }

    private static func make<Content: View>(
        titled title: String,
        view: Content,
        resizable: Bool,
        size: NSSize?
    ) -> NSWindow {
        let window = NSWindow(contentViewController: NSHostingController(rootView: view))
        window.title = title
        window.styleMask = resizable
            ? [.titled, .closable, .miniaturizable, .resizable]
            : [.titled, .closable, .miniaturizable]
        // Closing a window must not destroy it, or reopening it crashes.
        window.isReleasedWhenClosed = false
        if let size { window.setContentSize(size) }
        window.center()
        return window
    }

    private static func present(_ window: NSWindow?) {
        // An app with no Dock icon is not frontmost by default, so the window
        // would otherwise open behind whatever the person is looking at.
        NSApp.activate(ignoringOtherApps: true)
        window?.makeKeyAndOrderFront(nil)
    }
}

/// Launch time wiring, and the URL the widget opens.
@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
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
            Windows.showHealth()
        } else {
            Windows.showSettings()
        }
    }

    /// Opening the app again should show the window rather than do nothing.
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows: Bool) -> Bool {
        Windows.showSettings()
        return true
    }
}
