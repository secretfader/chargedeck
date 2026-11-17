import Foundation
import Network
import SwiftUI

/// How the phone reaches the Mac.
///
/// Three jobs that all have to work before a scan means anything: finding the
/// machine, remembering how to reach it, and asking it things.
///
/// Finding it is Bonjour. A home network hands out a different address
/// whenever it pleases, so an address typed in once is an address that stops
/// working, and the Mac advertises `_chargedeck._tcp` precisely so nobody has
/// to go looking.
///
/// Remembering it is the pairing code. The Mac shows a QR carrying its name,
/// its port and the token; scanning that is one gesture instead of three
/// chances to mistype something. The token is the only thing standing between
/// the charger and anyone else on the network, so it goes in the keychain
/// rather than in defaults.
@MainActor
final class Link: ObservableObject {
    /// What the phone knows about the Mac, once paired.
    struct Pairing: Equatable {
        var host: String
        var port: Int
        var token: String
    }

    /// Where the connection stands, in the terms a person would use.
    enum Standing: Equatable {
        case unpaired
        case looking
        case ready(String)
        case unreachable(String)
    }

    @Published private(set) var standing: Standing = .unpaired
    @Published private(set) var state: ChargerState?
    @Published private(set) var lastScan: String?

    private var pairing: Pairing?
    private var browser: NWBrowser?
    /// The address Bonjour found, which overrides the paired name because the
    /// name is a label and this is where the machine actually is.
    private var resolved: String?

    init() {
        pairing = Keep.load()
        if pairing != nil {
            standing = .looking
            browse()
        }
    }

    /// Whether anything has been paired yet.
    var isPaired: Bool { pairing != nil }

    /// Take the code scanned off the Mac's screen.
    ///
    /// Returns what went wrong, or nothing when it worked.
    func pair(with code: String) -> String? {
        guard let url = URLComponents(string: code),
              url.scheme == "chargedeck",
              url.host == "pair"
        else {
            return "That is not a Chargedeck pairing code."
        }
        let items = url.queryItems ?? []
        let value = { (name: String) in items.first { $0.name == name }?.value }

        guard let host = value("host"),
              let token = value("token"),
              let port = value("port").flatMap(Int.init)
        else {
            return "That pairing code is missing something."
        }

        let found = Pairing(host: host, port: port, token: token)
        pairing = found
        Keep.save(found)
        standing = .looking
        browse()
        return nil
    }

    /// Forget the Mac.
    func unpair() {
        pairing = nil
        resolved = nil
        Keep.clear()
        browser?.cancel()
        browser = nil
        state = nil
        standing = .unpaired
    }

    /// Watch the network for the Mac.
    private func browse() {
        browser?.cancel()
        let found = NWBrowser(
            for: .bonjour(type: "_chargedeck._tcp", domain: nil),
            using: .tcp
        )
        found.browseResultsChangedHandler = { [weak self] results, _ in
            Task { @MainActor in self?.take(results) }
        }
        found.start(queue: .main)
        browser = found
    }

    /// Note what Bonjour turned up.
    private func take(_ results: Set<NWBrowser.Result>) {
        // Any Chargedeck on the network will do. There is only ever one Mac
        // with the charger on it, and insisting the advertised name matches
        // what was paired would break the moment somebody renames their Mac.
        let first = results.compactMap { result -> String? in
            guard case let .service(name, _, _, _) = result.endpoint else { return nil }
            return name
        }.first

        guard let first else {
            if case .ready = standing { standing = .looking }
            return
        }
        resolved = "\(first).local"
        Task { await refresh() }
    }

    /// Where to send a request.
    private func base() -> URL? {
        guard let pairing else { return nil }
        let host = resolved ?? "\(pairing.host).local"
        return URL(string: "http://\(host):\(pairing.port)")
    }

    /// Ask the Mac what the charger is doing.
    func refresh() async {
        guard let pairing, let base = base() else { return }
        do {
            let data = try await send(base.appendingPathComponent("v1/state"), token: pairing.token)
            state = try JSONDecoder().decode(ChargerState.self, from: data)
            standing = .ready(base.host() ?? pairing.host)
        } catch {
            standing = .unreachable(error.localizedDescription)
        }
    }

    /// Tell the Mac which pack is on the charger.
    func bind(serial: String, channel: Int?) async -> Bound {
        guard let pairing, let base = base() else {
            return .failed("Not paired with a Mac yet.")
        }
        var request = URLRequest(url: base.appendingPathComponent("v1/bind"))
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        var body: [String: Any] = ["serial": serial]
        if let channel { body["channel"] = channel }
        request.httpBody = try? JSONSerialization.data(withJSONObject: body)

        do {
            let data = try await send(request, token: pairing.token)
            let answer = try JSONSerialization.jsonObject(with: data) as? [String: Any] ?? [:]
            lastScan = serial
            await refresh()
            return Bound(answer)
        } catch {
            return .failed(error.localizedDescription)
        }
    }

    /// What a bind turned out to mean.
    enum Bound: Equatable {
        case attached(name: String, channel: Int, fresh: Bool)
        case waiting(name: String, fresh: Bool)
        case ambiguous(channels: [Int])
        case failed(String)

        init(_ answer: [String: Any]) {
            let name = answer["name"] as? String ?? "that pack"
            let fresh = answer["fresh"] as? Bool ?? false
            switch answer["outcome"] as? String {
            case "attached":
                self = .attached(name: name, channel: answer["channel"] as? Int ?? 0, fresh: fresh)
            case "waiting":
                self = .waiting(name: name, fresh: fresh)
            case "ambiguous":
                self = .ambiguous(channels: answer["channels"] as? [Int] ?? [1, 2])
            default:
                self = .failed(answer["error"] as? String ?? "The Mac said something unexpected.")
            }
        }
    }

    private func send(_ url: URL, token: String) async throws -> Data {
        try await send(URLRequest(url: url), token: token)
    }

    private func send(_ request: URLRequest, token: String) async throws -> Data {
        var request = request
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        request.timeoutInterval = 8

        let (data, response) = try await URLSession.shared.data(for: request)
        guard let http = response as? HTTPURLResponse else { return data }
        guard (200..<300).contains(http.statusCode) else {
            let said = (try? JSONSerialization.jsonObject(with: data) as? [String: Any])?["error"]
            throw Trouble.refused(http.statusCode, said as? String ?? "no reason given")
        }
        return data
    }

    enum Trouble: LocalizedError {
        case refused(Int, String)

        var errorDescription: String? {
            switch self {
            case let .refused(401, _): "The Mac did not accept the token. Pair again."
            case let .refused(code, why): "The Mac answered \(code): \(why)"
            }
        }
    }
}

/// Where the pairing is kept.
///
/// The token goes in the keychain rather than in defaults, because it is the
/// only thing standing between the charger and anyone else on the network,
/// and defaults are readable by anything that can read the container.
private enum Keep {
    private static let account = "pairing"
    private static let service = "com.secretfader.chargedeck.phone"

    static func save(_ pairing: Link.Pairing) {
        let body = "\(pairing.host)\u{1F}\(pairing.port)\u{1F}\(pairing.token)"
        clear()
        let item: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecValueData as String: Data(body.utf8),
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlock,
        ]
        SecItemAdd(item as CFDictionary, nil)
    }

    static func load() -> Link.Pairing? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true,
        ]
        var out: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &out) == errSecSuccess,
              let data = out as? Data,
              let body = String(data: data, encoding: .utf8)
        else { return nil }

        let parts = body.split(separator: "\u{1F}", omittingEmptySubsequences: false)
        guard parts.count == 3, let port = Int(parts[1]) else { return nil }
        return Link.Pairing(host: String(parts[0]), port: port, token: String(parts[2]))
    }

    static func clear() {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        SecItemDelete(query as CFDictionary)
    }
}
