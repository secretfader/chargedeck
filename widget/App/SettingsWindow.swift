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

    /// Opening the app again should show the window rather than do nothing.
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows: Bool) -> Bool {
        showSettings()
        return true
    }

    /// The widget opens `chargedeck://` when clicked.
    func application(_ application: NSApplication, open urls: [URL]) {
        showSettings()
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
}
