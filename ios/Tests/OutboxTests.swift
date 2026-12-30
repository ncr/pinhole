import XCTest
@testable import PinholeCamera

@MainActor
final class OutboxTests: XCTestCase {
    private var folder: URL!

    override func setUp() async throws {
        folder = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
    }

    override func tearDown() async throws {
        try? FileManager.default.removeItem(at: folder)
    }

    func testOnlyAPairingLinkIsAComputer() {
        let token = String(repeating: "a", count: 64)
        let good = Computer(link: URL(string: "pinhole-camera://pair?name=desk&address=100.64.0.1:8747&token=\(token)")!)
        XCTAssertEqual(good, Computer(name: "desk", address: "100.64.0.1:8747", token: token))
        XCTAssertEqual(good, Computer(link: URL(string: "http://100.64.0.1:8747/pair#name=desk&address=100.64.0.1:8747&token=\(token)")!))
        XCTAssertEqual(good?.request("GET", "hello").url?.absoluteString, "http://100.64.0.1:8747/hello")
        for bad in ["https://example.com", "pinhole-camera://pair?name=desk", "pinhole-camera://pair?name=desk&address=100.64.0.1:8747&token=short"] {
            XCTAssertNil(Computer(link: URL(string: bad)!), bad)
        }
    }

    func testAPhotoStaysUntilEveryComputerHasIt() throws {
        let shot = Shot(id: "A", name: "IMG_1.HEIC", taken: 5)
        // Not paired (Computers.shared), so nothing is sent from here.
        let item = Outbox.Item(shot: shot, waiting: ["desk", "laptop"], since: .now)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        try JSONEncoder().encode(item).write(to: folder.appending(path: "one.json"))
        try Data([1, 2, 3]).write(to: folder.appending(path: "one.photo"))
        let files = { try FileManager.default.contentsOfDirectory(atPath: self.folder.path).sorted() }

        let outbox = Outbox(folder: folder)
        XCTAssertEqual(outbox.left, ["desk": 1, "laptop": 1])
        outbox.settle("one", "desk", status: 201)
        outbox.settle("one", "laptop", status: nil)
        XCTAssertEqual(outbox.left, ["laptop": 1])
        // As the app starts again.
        let again = Outbox(folder: folder)
        XCTAssertEqual(again.left, ["laptop": 1])
        again.settle("one", "laptop", status: 401)
        XCTAssertEqual(again.states["laptop"], .refused)
        XCTAssertEqual(try files(), ["one.json", "one.photo"])
        again.settle("one", "laptop", status: 200)
        XCTAssertEqual(again.left, [:])
        XCTAssertEqual(try files(), [])
    }

    func testAShotIsOneHeaderLine() {
        let header = Shot(id: "A", name: "IMG_1.HEIC", taken: 5, latitude: 50.5, longitude: 19).header
        XCTAssertFalse(header.contains("\n"))
        XCTAssertTrue(header.contains("\"taken\":5"))
    }
}
