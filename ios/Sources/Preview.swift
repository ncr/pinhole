import AVFoundation
import SwiftUI

/// What the camera sees, level however the phone is held.
struct Preview: UIViewRepresentable {
    @ObservedObject var camera: Camera

    final class Surface: UIView {
        override class var layerClass: AnyClass { AVCaptureVideoPreviewLayer.self }
        var video: AVCaptureVideoPreviewLayer { layer as! AVCaptureVideoPreviewLayer }
        var turning: NSKeyValueObservation?
        var turned: AVCaptureDevice.RotationCoordinator?
        var tapped: ((CGPoint, CGPoint) -> Void)?

        @objc func tap(_ gesture: UITapGestureRecognizer) {
            let point = gesture.location(in: self)
            tapped?(point, video.captureDevicePointConverted(fromLayerPoint: point))
        }
    }

    /// Where it was tapped, for the square drawn there.
    var focused: (CGPoint) -> Void

    func makeUIView(context: Context) -> Surface {
        let view = Surface()
        view.video.session = camera.session
        view.video.videoGravity = .resizeAspectFill
        view.addGestureRecognizer(UITapGestureRecognizer(target: view, action: #selector(Surface.tap)))
        camera.preview = view.video
        return view
    }

    func updateUIView(_ view: Surface, context: Context) {
        view.tapped = { point, sensor in
            focused(point)
            camera.focus(at: sensor)
        }
        guard let rotation = camera.rotation, view.turned !== rotation else { return }
        view.turned = rotation
        view.turning = rotation.observe(\.videoRotationAngleForHorizonLevelPreview, options: [.initial, .new]) { [weak view] rotation, _ in
            let angle = rotation.videoRotationAngleForHorizonLevelPreview
            DispatchQueue.main.async {
                if let connection = view?.video.connection, connection.isVideoRotationAngleSupported(angle) {
                    connection.videoRotationAngle = angle
                }
            }
        }
    }
}
