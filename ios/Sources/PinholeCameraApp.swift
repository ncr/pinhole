import SwiftUI

/// iOS hands a finished background upload to the app delegate alone.
final class AppDelegate: NSObject, UIApplicationDelegate {
    func application(_ application: UIApplication, handleEventsForBackgroundURLSession identifier: String,
                     completionHandler: @escaping () -> Void) {
        Outbox.shared.backgroundDone = completionHandler
    }
}

@main
struct PinholeCameraApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    @Environment(\.scenePhase) private var phase
    @StateObject private var camera = Camera()
    @StateObject private var outbox = Outbox.shared
    @StateObject private var computers = Computers.shared

    var body: some Scene {
        WindowGroup {
            CameraView(camera: camera, outbox: outbox, computers: computers)
                .preferredColorScheme(.dark)
                .statusBarHidden()
                // The iPhone's own camera read the code `pinhole phone` shows.
                .onOpenURL { computers.offered = Computer(link: $0) }
                .onChange(of: phase, initial: true) { _, now in
                    switch now {
                    case .active:
                        camera.start()
                        outbox.sendWaiting()
                    case .background:
                        camera.stop()
                        outbox.leaveToSystem()
                    default: break
                    }
                }
        }
    }
}
