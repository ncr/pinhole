import Foundation
import Network
import UIKit

/// A photo as Pinhole is told of it: the X-Pinhole-Photo header.
struct Shot: Codable, Equatable {
    /// Photos' own id for it, which iCloud's becomes.
    var id: String
    var name: String
    /// Milliseconds since 1970.
    var taken: Int64
    var width: Int?
    var height: Int?
    var latitude: Double?
    var longitude: Double?

    /// One line of plain ASCII, as a header must be.
    var header: String {
        String(data: (try? JSONEncoder().encode(self)) ?? Data(), encoding: .utf8) ?? "{}"
    }
}

/// Photos on their way to the paired computers. Each is a file on this
/// phone until every computer has it, so one that is asleep, or a phone
/// with no network, gets them later. Photos and iCloud have them anyway:
/// after a few days a computer has had them from there, and they go.
@MainActor
final class Outbox: NSObject, ObservableObject {
    static let shared = Outbox(folder: URL.applicationSupportDirectory.appending(path: "Outbox"))

    struct Item: Codable {
        var shot: Shot
        /// The computers that do not have it yet.
        var waiting: [String]
        var since: Date
    }

    enum State { case sending, waiting, refused }

    /// Photos each computer still waits for.
    @Published private(set) var left: [String: Int] = [:]
    @Published private(set) var states: [String: State] = [:]

    private static let keptFor: TimeInterval = 3 * 24 * 3600
    private let folder: URL
    private(set) var items: [String: Item] = [:]
    /// Uploads of this app's own under way, "photo computer".
    private var going: Set<String> = []
    private let network = NWPathMonitor()
    var backgroundDone: (() -> Void)?

    private let direct: URLSession = {
        let settings = URLSessionConfiguration.ephemeral
        settings.timeoutIntervalForRequest = 15
        settings.allowsConstrainedNetworkAccess = true
        return URLSession(configuration: settings)
    }()

    /// iOS goes on with these when the app is not running.
    private lazy var system: URLSession = {
        let settings = URLSessionConfiguration.background(withIdentifier: "dev.ncr.pinhole.camera.outbox")
        settings.isDiscretionary = false
        settings.sessionSendsLaunchEvents = true
        settings.timeoutIntervalForResource = 24 * 3600
        return URLSession(configuration: settings, delegate: self, delegateQueue: .main)
    }()

    init(folder: URL) {
        self.folder = folder
        super.init()
        try? FileManager.default.createDirectory(
            at: folder, withIntermediateDirectories: true,
            attributes: [.protectionKey: FileProtectionType.completeUntilFirstUserAuthentication])
        for file in (try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil)) ?? []
        where file.pathExtension == "json" {
            guard let item = try? JSONDecoder().decode(Item.self, from: Data(contentsOf: file)) else { continue }
            items[file.deletingPathExtension().lastPathComponent] = item
        }
        count()
    }

    /// Back on a network, or Tailscale up again: what waits goes.
    func watchNetwork() {
        _ = system
        network.pathUpdateHandler = { [weak self] path in
            guard path.status == .satisfied else { return }
            Task { @MainActor in self?.sendWaiting() }
        }
        network.start(queue: .main)
    }

    /// A photo just taken, sent at once.
    func add(_ photo: Data, _ shot: Shot, to computers: [Computer]) {
        guard !computers.isEmpty else { return }
        let key = UUID().uuidString
        do {
            try photo.write(to: file(key), options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
        } catch { return }
        items[key] = Item(shot: shot, waiting: computers.map(\.id), since: .now)
        save(key)
        sendWaiting()
    }

    func sendWaiting() {
        let paired = Computers.shared.all
        for (key, item) in items {
            let waiting = item.waiting.filter { name in paired.contains { $0.id == name } }
            if waiting.isEmpty || item.since.timeIntervalSinceNow < -Self.keptFor {
                drop(key)
                continue
            }
            for computer in paired where waiting.contains(computer.id) {
                Task { await send(key, to: computer) }
            }
        }
        count()
    }

    private func upload(_ item: Item, to computer: Computer) -> URLRequest {
        var request = computer.request("PUT", "photo")
        request.setValue(item.shot.header, forHTTPHeaderField: "X-Pinhole-Photo")
        request.setValue("application/octet-stream", forHTTPHeaderField: "Content-Type")
        return request
    }

    private func send(_ key: String, to computer: Computer) async {
        let one = "\(key) \(computer.id)"
        guard let item = items[key], going.insert(one).inserted else { return }
        states[computer.id] = .sending
        // Half a minute more if the app is left meanwhile.
        let time = UIApplication.shared.beginBackgroundTask(withName: "photo")
        let answer = try? await direct.upload(for: upload(item, to: computer), fromFile: file(key))
        going.remove(one)
        settle(key, computer.id, status: (answer?.1 as? HTTPURLResponse)?.statusCode)
        UIApplication.shared.endBackgroundTask(time)
    }

    /// The app is being left: what still waits is iOS's to send.
    func leaveToSystem() {
        system.getAllTasks { tasks in
            let given = Set(tasks.compactMap(\.taskDescription))
            Task { @MainActor in
                for (key, item) in self.items {
                    for computer in Computers.shared.all where item.waiting.contains(computer.id) {
                        let one = "\(key) \(computer.id)"
                        if given.contains(one) || self.going.contains(one) { continue }
                        let task = self.system.uploadTask(with: self.upload(item, to: computer), fromFile: self.file(key))
                        task.taskDescription = one
                        task.resume()
                    }
                }
            }
        }
    }

    /// How sending one went; no status: the computer was not reached.
    func settle(_ key: String, _ computer: String, status: Int?) {
        if status == 200 || status == 201 {
            items[key]?.waiting.removeAll { $0 == computer }
            if items[key]?.waiting.isEmpty == true { drop(key) } else { save(key) }
        }
        states[computer] = status == 401 ? .refused : .waiting
        count()
    }

    private func file(_ key: String) -> URL { folder.appending(path: "\(key).photo") }
    private func note(_ key: String) -> URL { folder.appending(path: "\(key).json") }

    private func save(_ key: String) {
        guard let item = items[key], let data = try? JSONEncoder().encode(item) else { return }
        try? data.write(to: note(key), options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
        count()
    }

    private func drop(_ key: String) {
        items[key] = nil
        try? FileManager.default.removeItem(at: note(key))
        try? FileManager.default.removeItem(at: file(key))
    }

    private func count() {
        left = items.values.flatMap(\.waiting).reduce(into: [:]) { $0[$1, default: 0] += 1 }
    }
}

extension Outbox: URLSessionDataDelegate {
    nonisolated func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        let parts = (task.taskDescription ?? "").split(separator: " ", maxSplits: 1).map(String.init)
        let status = error == nil ? (task.response as? HTTPURLResponse)?.statusCode : nil
        guard parts.count == 2 else { return }
        MainActor.assumeIsolated { settle(parts[0], parts[1], status: status) }
    }

    nonisolated func urlSessionDidFinishEvents(forBackgroundURLSession session: URLSession) {
        MainActor.assumeIsolated {
            backgroundDone?()
            backgroundDone = nil
        }
    }
}
