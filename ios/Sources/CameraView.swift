import AVFoundation
import AVKit
import SwiftUI

/// The camera's screen, laid out as the iPhone's own: the picture, the
/// lenses over its foot, and below it the last photo, the shutter, the flip.
struct CameraView: View {
    @ObservedObject var camera: Camera
    @ObservedObject var outbox: Outbox
    @ObservedObject var computers: Computers
    @State private var showsComputers = false
    @State private var focus: CGPoint?
    @State private var pinched: CGFloat?
    @State private var blink = false

    var body: some View {
        VStack(spacing: 0) {
            top.frame(height: 52)
            picture.aspectRatio(3 / 4, contentMode: .fit).clipped()
            Spacer(minLength: 0)
            controls
            Spacer(minLength: 0)
        }
        .background(.black)
        // The volume buttons and the Camera Control press the shutter.
        .onCameraCaptureEvent(isEnabled: camera.access == .granted) { event in
            if event.phase == .ended { camera.shoot() }
        }
        .onChange(of: camera.shutters) {
            blink = true
            withAnimation(.easeOut(duration: 0.2)) { blink = false }
        }
        .sheet(isPresented: $showsComputers) { ComputersView(computers: computers, outbox: outbox) }
        .alert("Send photos to \(computers.offered?.name ?? "")?", isPresented: .init(
            get: { computers.offered != nil && !showsComputers }, set: { if !$0 { computers.offered = nil } }),
               presenting: computers.offered) { computer in
            Button("Pair") {
                computers.add(computer)
                showsComputers = true
            }
            Button("Cancel", role: .cancel) {}
        } message: { _ in Text("Each photo you take goes there at once, and to iCloud as always.") }
        .alert("The photo was not saved in Photos", isPresented: $camera.notSaved) {
            Button("Open Settings") { openSettings() }
            Button("OK", role: .cancel) {}
        } message: { Text("Without that it does not go to iCloud. Allow Pinhole to add photos in Settings.") }
        .task { outbox.watchNetwork() }
    }

    private var flashSymbol: String {
        switch camera.flash {
        case .on: "bolt.fill"
        case .off: "bolt.slash.fill"
        default: "bolt.badge.automatic.fill"
        }
    }

    private var top: some View {
        HStack {
            if camera.hasFlash {
                Button {
                    camera.flash = switch camera.flash { case .auto: .on; case .on: .off; default: .auto }
                } label: {
                    Image(systemName: flashSymbol).frame(width: 44, height: 44)
                }
                .accessibilityLabel("Flash")
            }
            Spacer()
            Button { showsComputers = true } label: {
                HStack(spacing: 6) {
                    if computers.all.isEmpty {
                        Image(systemName: "desktopcomputer")
                        Text("Pair a computer")
                    }
                    ForEach(computers.all) { computer in
                        let left = outbox.left[computer.id] ?? 0
                        Circle().fill(left == 0 ? .green : .orange).frame(width: 7, height: 7)
                        Text(left == 0 ? computer.name : "\(computer.name) \(left)")
                    }
                }
                .font(.footnote.weight(.medium))
                .frame(height: 44)
            }
        }
        .foregroundStyle(.white)
        .padding(.horizontal, 12)
    }

    @ViewBuilder private var picture: some View {
        switch camera.access {
        case .denied:
            VStack(spacing: 12) {
                Text("Pinhole may not use the camera")
                Button("Open Settings") { openSettings() }.buttonStyle(.bordered)
            }.frame(maxWidth: .infinity, maxHeight: .infinity)
        case .missing:
            Text("No camera here").foregroundStyle(.secondary).frame(maxWidth: .infinity, maxHeight: .infinity)
        default:
            Preview(camera: camera) { point in
                focus = point
                Task {
                    try? await Task.sleep(for: .seconds(1))
                    if focus == point { focus = nil }
                }
            }
            .overlay { if blink { Color.black } }
            .overlay {
                if let focus {
                    Rectangle().stroke(.yellow, lineWidth: 1).frame(width: 76, height: 76).position(focus).allowsHitTesting(false)
                }
            }
            .overlay(alignment: .bottom) { lenses.padding(.bottom, 14) }
            .gesture(MagnifyGesture()
                .onChanged { value in
                    if pinched == nil { pinched = camera.zoom }
                    camera.set(zoom: (pinched ?? 1) * value.magnification)
                }
                .onEnded { _ in pinched = nil })
        }
    }

    private static func said(_ zoom: CGFloat) -> String {
        Double(zoom).formatted(FloatingPointFormatStyle<Double>().precision(.fractionLength(0...1)))
    }

    /// The lens in use is the one last passed; it says the zoom itself.
    private var lenses: some View {
        let used = camera.stops.last { $0 <= camera.zoom + 0.01 } ?? camera.stops.first
        return HStack(spacing: 8) {
            ForEach(camera.stops, id: \.self) { stop in
                Button { camera.set(zoom: stop, smoothly: true) } label: {
                    let on = stop == used
                    Text(verbatim: Self.said(on ? camera.zoom : stop) + (on ? "×" : ""))
                        .font(.system(size: on ? 14 : 12, weight: .semibold)).monospacedDigit()
                        .foregroundStyle(on ? .yellow : .white)
                        .frame(width: on ? 40 : 32, height: on ? 40 : 32)
                        .background(.black.opacity(0.45), in: .circle)
                        .frame(minWidth: 44, minHeight: 44)
                }
            }
        }
    }

    private var controls: some View {
        HStack {
            Button { if let photos = URL(string: "photos-redirect://") { UIApplication.shared.open(photos) } } label: {
                Group {
                    if let last = camera.last {
                        Image(uiImage: last).resizable().scaledToFill()
                    } else {
                        Color.white.opacity(0.12)
                    }
                }
                .frame(width: 52, height: 52).clipShape(.rect(cornerRadius: 8))
            }
            .accessibilityLabel("Last photo, in Photos")
            Spacer()
            Button { camera.shoot() } label: {
                Circle().fill(.white).frame(width: 64, height: 64)
                    .padding(5).overlay { Circle().stroke(.white, lineWidth: 4) }
            }
            .buttonStyle(Shutter())
            .accessibilityLabel("Take a photo")
            Spacer()
            Button { camera.flip() } label: {
                Image(systemName: "arrow.triangle.2.circlepath").font(.title2).foregroundStyle(.white)
                    .frame(width: 52, height: 52).background(.white.opacity(0.12), in: .circle)
            }
            .accessibilityLabel("Other camera")
        }
        .padding(.horizontal, 28)
    }

    private struct Shutter: ButtonStyle {
        func makeBody(configuration: Configuration) -> some View {
            configuration.label.scaleEffect(configuration.isPressed ? 0.92 : 1).animation(.snappy(duration: 0.12), value: configuration.isPressed)
        }
    }

    private func openSettings() {
        if let settings = URL(string: UIApplication.openSettingsURLString) { UIApplication.shared.open(settings) }
    }
}

/// The computers paired, whether each answers, and how to pair one more.
struct ComputersView: View {
    @ObservedObject var computers: Computers
    @ObservedObject var outbox: Outbox
    @State private var answers: [String: Bool] = [:]
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            List {
                if !computers.all.isEmpty {
                    Section {
                        ForEach(computers.all) { computer in
                            LabeledContent(computer.name) { Text(state(computer)) }
                                .task(id: computer) { answers[computer.id] = await computers.answers(computer) }
                        }
                        .onDelete { for i in $0 { computers.remove(computers.all[i]) } }
                    }
                }
                Section("Pair a computer") {
                    Text("On the computer, run `pinhole phone` in a terminal, then point this camera at the code it shows. Both need Tailscale on.")
                }
            }
            .navigationTitle("Computers")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("Done") { dismiss() } }
        }
        .presentationDetents([.medium, .large])
    }

    private func state(_ computer: Computer) -> LocalizedStringKey {
        if outbox.states[computer.id] == .refused { return "Pair it again" }
        let left = outbox.left[computer.id] ?? 0
        if left > 0 { return "\(left) waiting" }
        return switch answers[computer.id] {
        case nil: "…"
        case true?: "Connected"
        case false?: "Not reached now"
        }
    }
}
