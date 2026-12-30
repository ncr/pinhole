import Foundation
import Security

/// A computer paired with this phone: where Pinhole there takes photos in,
/// and the token that lets this phone in (core/src/phone.rs).
struct Computer: Codable, Equatable, Identifiable {
    let name: String
    let address: String
    let token: String

    var id: String { name }

    init(name: String, address: String, token: String) {
        self.name = name
        self.address = address
        self.token = token
    }

    /// From the link in the code `pinhole phone` shows, which is a page of the
    /// computer's, or the link to this app on that page; nil for any other.
    init?(link: URL) {
        let page = link.scheme == "http" && link.path() == "/pair"
        guard page || (link.scheme == "pinhole-camera" && link.host() == "pair"),
              let items = URLComponents(string: "?" + ((page ? link.fragment() : link.query()) ?? ""))?.queryItems else { return nil }
        let value = { (name: String) in items.first { $0.name == name }?.value ?? "" }
        self.init(name: value("name"), address: value("address"), token: value("token"))
        guard !name.isEmpty, token.count >= 32, URL(string: "http://\(address)/hello")?.port != nil else { return nil }
    }

    func request(_ method: String, _ path: String) -> URLRequest {
        var request = URLRequest(url: URL(string: "http://\(address)/\(path)")!)
        request.httpMethod = method
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        return request
    }
}

/// The computers paired, kept in the keychain, as their tokens are secrets.
@MainActor
final class Computers: ObservableObject {
    static let shared = Computers()

    @Published private(set) var all: [Computer]
    /// One whose code was just read, to be paired if the person says so.
    @Published var offered: Computer?

    private static let query: [CFString: Any] = [
        kSecClass: kSecClassGenericPassword,
        kSecAttrService: "dev.ncr.pinhole.camera.computers",
        kSecAttrAccount: "all",
    ]

    init() {
        var found: CFTypeRef?
        SecItemCopyMatching(Self.query.merging([kSecReturnData: true]) { $1 } as CFDictionary, &found)
        all = (found as? Data).flatMap { try? JSONDecoder().decode([Computer].self, from: $0) } ?? []
    }

    /// Whether it answers, and lets this phone in.
    func answers(_ computer: Computer) async -> Bool {
        var request = computer.request("GET", "hello")
        request.timeoutInterval = 8
        let answer = try? await URLSession.shared.data(for: request)
        return (answer?.1 as? HTTPURLResponse)?.statusCode == 200
    }

    /// Paired again under the same name, it takes the old one's place.
    func add(_ computer: Computer) {
        all.removeAll { $0.id == computer.id }
        all.append(computer)
        save()
    }

    func remove(_ computer: Computer) {
        all.removeAll { $0.id == computer.id }
        save()
    }

    private func save() {
        SecItemDelete(Self.query as CFDictionary)
        // Read while the phone is locked too: an upload may end then.
        SecItemAdd(Self.query.merging([
            kSecValueData: (try? JSONEncoder().encode(all)) ?? Data(),
            kSecAttrAccessible: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
        ]) { $1 } as CFDictionary, nil)
    }
}
