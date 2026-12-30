import AVFoundation
import CoreLocation
import ImageIO
import Photos
import UIKit

/// The camera itself: the session, its lenses, and each photo taken: into
/// Photos, which takes it to iCloud as any other, and to the computers.
@MainActor
final class Camera: NSObject, ObservableObject {
    enum Access { case unknown, denied, granted, missing }

    @Published private(set) var access = Access.unknown
    @Published private(set) var front = false
    @Published private(set) var zoom: CGFloat = 1
    /// What the lens buttons say: 0.5, 1, 2, 5, as this iPhone has them.
    @Published private(set) var stops: [CGFloat] = [1]
    @Published private(set) var hasFlash = false
    @Published var flash = AVCaptureDevice.FlashMode.auto
    @Published private(set) var last: UIImage?
    /// Counted as the shutter closes: the view blinks.
    @Published private(set) var shutters = 0
    /// Photos would not take the last one.
    @Published var notSaved = false

    let session = AVCaptureSession()
    /// Told how the phone is held, for the preview's layer.
    @Published private(set) var rotation: AVCaptureDevice.RotationCoordinator?
    weak var preview: AVCaptureVideoPreviewLayer?

    private let output = AVCapturePhotoOutput()
    private let codes = AVCaptureMetadataOutput()
    private let queue = DispatchQueue(label: "camera")
    private var input: AVCaptureDeviceInput?
    private let place = CLLocationManager()
    /// What each photo being taken goes to, until it is done.
    private var taking: [Int64: Taking] = [:]
    /// The zoom factor of the lens called 1x.
    private var one: CGFloat = 1

    func start() {
        Task {
            guard AVCaptureDevice.default(for: .video) != nil else { return access = .missing }
            guard await AVCaptureDevice.requestAccess(for: .video) else { return access = .denied }
            access = .granted
            if input == nil { use(front: false) }
            queue.async { [session] in if !session.isRunning { session.startRunning() } }
            if PHPhotoLibrary.authorizationStatus(for: .addOnly) == .notDetermined {
                _ = await PHPhotoLibrary.requestAuthorization(for: .addOnly)
            }
            place.requestWhenInUseAuthorization()
            place.desiredAccuracy = kCLLocationAccuracyNearestTenMeters
            place.startUpdatingLocation()
        }
    }

    func stop() {
        place.stopUpdatingLocation()
        queue.async { [session] in if session.isRunning { session.stopRunning() } }
    }

    func flip() { use(front: !front) }

    private func use(front: Bool) {
        // The lenses as one camera that changes between them itself, where
        // the iPhone has them.
        let kinds: [AVCaptureDevice.DeviceType] = front
            ? [.builtInTrueDepthCamera, .builtInWideAngleCamera]
            : [.builtInTripleCamera, .builtInDualWideCamera, .builtInDualCamera, .builtInWideAngleCamera]
        let position: AVCaptureDevice.Position = front ? .front : .back
        guard let device = kinds.lazy.compactMap({ AVCaptureDevice.default($0, for: .video, position: position) }).first,
              let new = try? AVCaptureDeviceInput(device: device) else { return }

        session.beginConfiguration()
        session.sessionPreset = .photo
        if let input { session.removeInput(input) }
        guard session.canAddInput(new) else {
            if let input { session.addInput(input) }
            session.commitConfiguration()
            return
        }
        session.addInput(new)
        input = new
        if !session.outputs.contains(output), session.canAddOutput(output) {
            session.addOutput(output)
            output.maxPhotoQualityPrioritization = .quality
        }
        if !session.outputs.contains(codes), session.canAddOutput(codes) {
            session.addOutput(codes)
            codes.setMetadataObjectsDelegate(self, queue: .main)
        }
        if codes.availableMetadataObjectTypes.contains(.qr) { codes.metadataObjectTypes = [.qr] }
        // Up to 24 MP, as Camera takes them; 48 only makes them slow.
        let sizes = device.activeFormat.supportedMaxPhotoDimensions.filter { $0.width <= 6000 }
        if let best = sizes.max(by: { $0.width < $1.width }) { output.maxPhotoDimensions = best }
        if output.isResponsiveCaptureSupported { output.isResponsiveCaptureEnabled = true }
        session.commitConfiguration()

        self.front = front
        hasFlash = device.hasFlash
        one = 1 / device.displayVideoZoomFactorMultiplier
        let factors = [device.minAvailableVideoZoomFactor] + device.virtualDeviceSwitchOverVideoZoomFactors.map { CGFloat($0.doubleValue) }
        var shown = Set(factors.map { ($0 / one * 10).rounded() / 10 })
        if !front { shown.formUnion([1, 2]) }
        stops = shown.sorted()
        rotation = .init(device: device, previewLayer: preview)
        set(zoom: 1)
    }

    /// As the buttons say it: 1 is the main lens.
    func set(zoom wanted: CGFloat, smoothly: Bool = false) {
        guard let device = input?.device, (try? device.lockForConfiguration()) != nil else { return }
        let factor = min(max(wanted * one, device.minAvailableVideoZoomFactor), min(device.maxAvailableVideoZoomFactor, 15 * one))
        if smoothly { device.ramp(toVideoZoomFactor: factor, withRate: 24) } else { device.videoZoomFactor = factor }
        device.unlockForConfiguration()
        zoom = factor / one
    }

    /// Focus and light for this point (0 to 1, as the sensor lies).
    func focus(at point: CGPoint) {
        guard let device = input?.device, (try? device.lockForConfiguration()) != nil else { return }
        if device.isFocusPointOfInterestSupported {
            device.focusPointOfInterest = point
            device.focusMode = device.isFocusModeSupported(.continuousAutoFocus) ? .continuousAutoFocus : .autoFocus
        }
        if device.isExposurePointOfInterestSupported {
            device.exposurePointOfInterest = point
            device.exposureMode = .continuousAutoExposure
        }
        device.unlockForConfiguration()
    }

    func shoot() {
        guard access == .granted, session.isRunning, let connection = output.connection(with: .video) else { return }
        if let rotation { connection.videoRotationAngle = rotation.videoRotationAngleForHorizonLevelCapture }
        let settings = output.availablePhotoCodecTypes.contains(.hevc)
            ? AVCapturePhotoSettings(format: [AVVideoCodecKey: AVVideoCodecType.hevc]) : AVCapturePhotoSettings()
        settings.maxPhotoDimensions = output.maxPhotoDimensions
        settings.photoQualityPrioritization = .quality
        if hasFlash, output.supportedFlashModes.contains(flash) { settings.flashMode = flash }
        let location = place.location.flatMap { $0.timestamp.timeIntervalSinceNow > -300 && $0.horizontalAccuracy >= 0 ? $0 : nil }
        if let location { settings.metadata = [kCGImagePropertyGPSDictionary as String: Self.gps(location)] }

        let id = settings.uniqueID
        let one = Taking(closed: { [weak self] in self?.shutters += 1 }) { [weak self] photo in
            self?.taking[id] = nil
            guard let self, let photo else { return }
            Task { await self.keep(photo, at: location) }
        }
        taking[id] = one
        output.capturePhoto(with: settings, delegate: one)
    }

    private static func gps(_ location: CLLocation) -> [String: Any] {
        let (lat, lon) = (location.coordinate.latitude, location.coordinate.longitude)
        return [
            kCGImagePropertyGPSLatitude as String: abs(lat), kCGImagePropertyGPSLatitudeRef as String: lat < 0 ? "S" : "N",
            kCGImagePropertyGPSLongitude as String: abs(lon), kCGImagePropertyGPSLongitudeRef as String: lon < 0 ? "W" : "E",
            kCGImagePropertyGPSAltitude as String: abs(location.altitude), kCGImagePropertyGPSAltitudeRef as String: location.altitude < 0 ? 1 : 0,
            kCGImagePropertyGPSHPositioningError as String: location.horizontalAccuracy,
        ]
    }

    /// The very same file into Photos and to the computers, so that Pinhole
    /// knows iCloud's for the one it has.
    private func keep(_ photo: Photo, at location: CLLocation?) async {
        last = photo.small ?? last
        let ending = photo.heic ? "HEIC" : "JPG"
        let name = "IMG_\(Self.stamp.string(from: photo.taken)).\(ending)"
        var id: String?
        do {
            try await PHPhotoLibrary.shared().performChanges {
                let request = PHAssetCreationRequest.forAsset()
                let options = PHAssetResourceCreationOptions()
                options.originalFilename = name
                request.addResource(with: .photo, data: photo.data, options: options)
                request.creationDate = photo.taken
                request.location = location
                id = request.placeholderForCreatedAsset?.localIdentifier
            }
        } catch { notSaved = true }
        // "UUID/L0/001": the UUID is what iCloud calls it.
        let shot = Shot(id: id.map { String($0.prefix { $0 != "/" }) } ?? UUID().uuidString, name: name,
                        taken: Int64(photo.taken.timeIntervalSince1970 * 1000), width: photo.width, height: photo.height,
                        latitude: location?.coordinate.latitude, longitude: location?.coordinate.longitude)
        Outbox.shared.add(photo.data, shot, to: Computers.shared.all)
    }

    private static let stamp: DateFormatter = {
        let format = DateFormatter()
        format.locale = Locale(identifier: "en_US_POSIX")
        format.dateFormat = "yyyyMMdd_HHmmss_SSS"
        return format
    }()
}

extension Camera: AVCaptureMetadataOutputObjectsDelegate {
    /// The code `pinhole phone` shows, seen by this camera.
    nonisolated func metadataOutput(_ output: AVCaptureMetadataOutput, didOutput objects: [AVMetadataObject], from connection: AVCaptureConnection) {
        let found = objects.lazy.compactMap { ($0 as? AVMetadataMachineReadableCodeObject)?.stringValue }
            .compactMap(URL.init(string:)).compactMap(Computer.init(link:)).first
        guard let found else { return }
        MainActor.assumeIsolated {
            let computers = Computers.shared
            if computers.offered == nil, !computers.all.contains(found) { computers.offered = found }
        }
    }
}

struct Photo {
    let data: Data
    let taken: Date
    let width: Int
    let height: Int
    let heic: Bool
    let small: UIImage?
}

/// One photo being taken.
private final class Taking: NSObject, AVCapturePhotoCaptureDelegate {
    private let closed: @MainActor () -> Void
    private let done: @MainActor (Photo?) -> Void
    private var photo: Photo?
    private var taken = Date.now

    init(closed: @escaping @MainActor () -> Void, done: @escaping @MainActor (Photo?) -> Void) {
        self.closed = closed
        self.done = done
    }

    func photoOutput(_ output: AVCapturePhotoOutput, willCapturePhotoFor settings: AVCaptureResolvedPhotoSettings) {
        taken = .now
        Task { @MainActor in closed() }
    }

    func photoOutput(_ output: AVCapturePhotoOutput, didFinishProcessingPhoto photo: AVCapturePhoto, error: Error?) {
        guard error == nil, let data = photo.fileDataRepresentation(), let source = CGImageSourceCreateWithData(data as CFData, nil) else { return }
        let options = [kCGImageSourceCreateThumbnailFromImageIfAbsent: true, kCGImageSourceCreateThumbnailWithTransform: true,
                       kCGImageSourceThumbnailMaxPixelSize: 240] as CFDictionary
        let size = photo.resolvedSettings.photoDimensions
        self.photo = Photo(data: data, taken: taken, width: Int(size.width), height: Int(size.height),
                           heic: CGImageSourceGetType(source) as String? == "public.heic",
                           small: CGImageSourceCreateThumbnailAtIndex(source, 0, options).map { UIImage(cgImage: $0) })
    }

    func photoOutput(_ output: AVCapturePhotoOutput, didFinishCaptureFor settings: AVCaptureResolvedPhotoSettings, error: Error?) {
        let photo = photo
        Task { @MainActor in done(photo) }
    }
}
