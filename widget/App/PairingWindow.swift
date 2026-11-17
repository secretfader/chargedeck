import AppKit
import CoreImage.CIFilterBuiltins
import SwiftUI

/// Setting up the phone, by showing it a QR code.
///
/// The phone needs three things to talk to this Mac: where it is, which port,
/// and the token. Typing those is three chances to get something wrong, and
/// the whole feature is built on a camera anyway, so it shows them as a code
/// to scan. The same gesture that identifies a battery also pairs the phone.
struct PairingWindow: View {
    @ObservedObject var agent: AgentController

    private var token: String? { agent.pairingToken }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Pair a phone")
                .font(.title3.weight(.semibold))

            if agent.servePort == 0 {
                off
            } else if let token {
                ready(token: token)
            } else {
                waiting
            }
        }
        .padding(20)
        .frame(width: 380)
    }

    /// Serving is turned off, which is the default.
    private var off: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("""
                Chargedeck is not serving the record, so there is nothing for a \
                phone to connect to. Turning this on opens a port on your local \
                network, which is why it is off until you ask.
                """)
                .font(.callout)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)

            Button("Serve on port 8787") {
                agent.servePort = 8787
            }
        }
    }

    /// Serving is on but the agent has not written a token yet.
    private var waiting: some View {
        Label(
            "Waiting for the agent to start serving. It writes the token the first time it does.",
            systemImage: "clock"
        )
        .font(.callout)
        .foregroundStyle(.secondary)
        .fixedSize(horizontal: false, vertical: true)
    }

    /// Everything the phone needs, as a code.
    private func ready(token: String) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Scan this in the Chargedeck app on your phone.")
                .font(.callout)
                .foregroundStyle(.secondary)

            if let code = qr(for: pairing(token: token)) {
                Image(nsImage: code)
                    .interpolation(.none)
                    .resizable()
                    .frame(width: 220, height: 220)
                    .background(.white)
                    .padding(6)
                    .background(.white)
                    .clipShape(RoundedRectangle(cornerRadius: 8))
                    .frame(maxWidth: .infinity, alignment: .center)
            }

            VStack(alignment: .leading, spacing: 3) {
                Text("\(Host.current().localizedName ?? "this Mac") on port \(agent.servePort)")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Text(token)
                    .font(.caption.monospaced())
                    .foregroundStyle(.tertiary)
                    .textSelection(.enabled)
            }

            Label(
                "Anyone who can reach this port and has that token can read your charger and file charges against your packs. It is on your local network only.",
                systemImage: "lock"
            )
            .font(.caption)
            .foregroundStyle(.secondary)
            .fixedSize(horizontal: false, vertical: true)

            Button("Turn serving off") { agent.servePort = 0 }
                .controlSize(.small)
        }
    }

    /// What the code says.
    ///
    /// A URL rather than bare JSON, so that a phone without the app still
    /// gets something it can act on rather than a screenful of braces.
    private func pairing(token: String) -> String {
        var parts = URLComponents()
        parts.scheme = "chargedeck"
        parts.host = "pair"
        parts.queryItems = [
            URLQueryItem(name: "host", value: Host.current().localizedName ?? "chargedeck"),
            URLQueryItem(name: "port", value: String(agent.servePort)),
            URLQueryItem(name: "token", value: token),
        ]
        return parts.url?.absoluteString ?? ""
    }

    /// Draw a QR code.
    private func qr(for text: String) -> NSImage? {
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(text.utf8)
        // The most forgiving level, because this gets read off a screen at
        // whatever angle somebody happens to be holding a phone.
        filter.correctionLevel = "H"
        guard let output = filter.outputImage else { return nil }

        let scaled = output.transformed(by: CGAffineTransform(scaleX: 10, y: 10))
        let context = CIContext()
        guard let cg = context.createCGImage(scaled, from: scaled.extent) else { return nil }
        return NSImage(cgImage: cg, size: NSSize(width: scaled.extent.width, height: scaled.extent.height))
    }
}
