import SwiftUI
import WebRTC

@MainActor @Observable
private final class PanelLayout {
    var expanded = false
    var pinned = false
    var cutout = CGSize.zero
    var preview: RTCVideoTrack?
    var aspect: CGFloat = 16.0 / 9

    var previewHeight: CGFloat {
        let width = max(212, cutout.width + 144) + 84 - 40
        return ceil(width * 9 / 16)
    }

    func size(open: Bool) -> CGSize {
        let rowHeight = cutout.height > 0 ? cutout.height : 34
        let width = max(212, cutout.width + 144) + (open ? 84 : 0)
        return CGSize(width: ceil(width / 2) * 2,
                      height: rowHeight + (open ? (cutout == .zero ? 154 : 142) + (preview == nil ? 0 : previewHeight + 10) : 0))
    }
}

@MainActor
final class Notch: NSPanel {
    let live = Live()
    private let layout = PanelLayout()
    private var hovered = false
    private var collapse: Task<Void, Never>?
    private var anchor = CGPoint.zero

    init() {
        super.init(contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        backgroundColor = .clear
        isOpaque = false
        hasShadow = false
        level = NSWindow.Level(rawValue: NSWindow.Level.statusBar.rawValue + 1)
        hidesOnDeactivate = false
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary]
        isReleasedWhenClosed = false
        acceptsMouseMovedEvents = true
        live.onPreview = { [weak self] track, size in
            guard let self else { return }
            if size.height > 0 { self.layout.aspect = size.width / size.height }
            self.layout.preview = track
            self.resize(open: self.layout.expanded)
        }
        let view = PanelContent(live: live, layout: layout, toggle: { [weak self] in self?.toggle() })
        let host = NSHostingView(rootView: view)
        host.sizingOptions = []
        host.safeAreaRegions = []
        contentView = host
        host.addTrackingArea(NSTrackingArea(rect: .zero, options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect],
                                            owner: self, userInfo: nil))
        place()
    }

    // AppKit would otherwise move a borderless panel below the menu bar.
    override func constrainFrameRect(_ frameRect: NSRect, to screen: NSScreen?) -> NSRect {
        frameRect
    }

    static func screen(for bounds: CGRect, among screens: [NSScreen]) -> NSScreen? {
        guard let primary = screens.first else { return nil }
        // WindowServer measures downward from the primary display's upper left.
        let window = CGRect(x: bounds.minX, y: primary.frame.maxY - bounds.maxY,
                            width: bounds.width, height: bounds.height)
        var largest: CGFloat = 0
        var selected: NSScreen?
        for display in screens {
            let overlap = display.frame.intersection(window)
            guard !overlap.isNull else { continue }
            let area = overlap.width * overlap.height
            if area > largest {
                largest = area
                selected = display
            }
        }
        return selected
    }

    private func activeScreen() -> NSScreen? {
        let screens = NSScreen.screens
        guard screens.count > 1, let app = NSWorkspace.shared.frontmostApplication else { return screens.first }
        if app.processIdentifier == getpid() { return screen ?? screens.first }
        let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements],
                                                 kCGNullWindowID) as? [[String: Any]] ?? []
        for window in windows {
            guard window[kCGWindowOwnerPID as String] as? pid_t == app.processIdentifier,
                  window[kCGWindowLayer as String] as? Int == 0,
                  let rect = window[kCGWindowBounds as String] as? NSDictionary,
                  let bounds = CGRect(dictionaryRepresentation: rect),
                  let display = Self.screen(for: bounds, among: screens) else { continue }
            return display
        }
        return screens.first { $0.frame.contains(NSEvent.mouseLocation) } ?? screens.first
    }

    @objc func followFocus(_ sender: Any) {
        guard let display = activeScreen(), display != screen else { return }
        place(on: display)
    }

    func place() {
        if let display = activeScreen() { place(on: display) }
    }

    func place(on display: NSScreen) {
        collapse?.cancel()
        hovered = false
        layout.expanded = layout.pinned
        let left = display.auxiliaryTopLeftArea?.maxX
        let right = display.auxiliaryTopRightArea?.minX
        if let left, let right, right > left {
            layout.cutout = CGSize(width: right - left, height: display.safeAreaInsets.top)
            anchor = CGPoint(x: (left + right) / 2, y: display.frame.maxY)
        } else {
            layout.cutout = .zero
            anchor = CGPoint(x: display.frame.midX, y: display.frame.maxY)
        }
        resize(open: layout.expanded)
    }

    private func resize(open: Bool) {
        let size = layout.size(open: open)
        setFrame(NSRect(x: anchor.x - size.width / 2, y: anchor.y - size.height,
                        width: size.width, height: size.height), display: true)
    }

    func show(_ open: Bool) {
        guard isVisible, !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion else {
            layout.expanded = open
            resize(open: open)
            return
        }
        guard open != layout.expanded else { return }
        // Keep enough room for the transition, then release the transparent hit area.
        if open {
            resize(open: true)
            contentView?.layoutSubtreeIfNeeded()
        }
        withAnimation(.smooth(duration: open ? 0.26 : 0.20), completionCriteria: .removed) {
            layout.expanded = open
        } completion: { [weak self] in
            guard let self, !self.layout.expanded else { return }
            self.resize(open: false)
        }
    }

    private func toggle() {
        layout.pinned.toggle()
        show(layout.pinned || hovered)
    }

    override func mouseEntered(with event: NSEvent) {
        hovered = true
        collapse?.cancel()
        if !layout.expanded { show(true) }
    }
    override func mouseExited(with event: NSEvent) {
        hovered = false
        collapse?.cancel()
        collapse = Task {
            try? await Task.sleep(for: .milliseconds(450))
            if !Task.isCancelled && !hovered && !layout.pinned && layout.expanded { show(false) }
        }
    }
}

private struct VideoPreview: NSViewRepresentable {
    let track: RTCVideoTrack

    func makeCoordinator() -> RTCVideoTrack { track }
    func makeNSView(context: Context) -> RTCMTLNSVideoView {
        let view = RTCMTLNSVideoView(frame: .zero)
        track.add(view)
        return view
    }

    func updateNSView(_ view: RTCMTLNSVideoView, context: Context) {}

    static func dismantleNSView(_ view: RTCMTLNSVideoView, coordinator: RTCVideoTrack) {
        coordinator.remove(view)
    }
}

private struct PanelContent: View {
    @State private var detailIndex = 0
    let live: Live
    let layout: PanelLayout
    private var expanded: Bool { layout.expanded }
    private var pinned: Bool { layout.pinned }
    private var cutout: CGSize { layout.cutout }
    let toggle: () -> Void
    private let mint = Color(red: 0.53, green: 0.95, blue: 0.78)
    private let coral = Color(red: 1, green: 0.49, blue: 0.44)

    var body: some View {
        let size = layout.size(open: expanded)
        let shape = UnevenRoundedRectangle(bottomLeadingRadius: expanded ? 26 : 15,
                                           bottomTrailingRadius: expanded ? 26 : 15)
        let full = layout.size(open: true)
        let compact = layout.size(open: false)
        VStack(spacing: 10) {
            // Keep the same symbols in the same display coordinates throughout the reveal.
            HStack(spacing: 9) {
                Button(action: toggle) {
                    Label("Kodrik Live", systemImage: "waveform")
                        .labelStyle(.iconOnly)
                }
                .font(.headline)
                .foregroundStyle(live.connected ? mint : .white)
                .help("Закрепить или свернуть панель")
                Image(systemName: !live.connected || live.muted ? "mic.slash" : "mic.fill")
                    .foregroundStyle(live.connected && !live.muted ? mint : .gray)
                    .accessibilityLabel(live.connected && !live.muted ? "Микрофон включён" : "Микрофон выключен")
                Spacer(minLength: cutout.width)
                if live.sharing || live.control {
                    Image(systemName: live.control ? "cursorarrow.click" : "display")
                        .foregroundStyle(mint)
                        .accessibilityLabel(live.control ? "Управление включено" : "Идёт показ")
                }
                if live.canStop { stopTask.fixedSize() }
                else {
                    Button("Закрепить или свернуть панель", systemImage: "chevron.down", action: toggle)
                        .rotationEffect(.degrees(expanded ? 180 : 0))
                }
            }
            .frame(width: compact.width - 26, height: compact.height)
            .overlay {
                HStack {
                    Button("Закрепить", systemImage: pinned ? "pin.fill" : "pin", action: toggle)
                        .foregroundStyle(pinned ? mint : .secondary)
                        .help("Закрепить панель")
                    Spacer()
                    Button("Выйти из Kodrik Live", systemImage: "xmark") { NSApp.terminate(nil) }
                        .help("Выйти из Kodrik Live")
                }
                .frame(width: full.width - 48)
                .opacity(expanded ? 1 : 0)
                .allowsHitTesting(expanded)
                .accessibilityHidden(!expanded)
            }
            .labelStyle(.iconOnly)
            .offset(y: -2)
            VStack(spacing: 10) {
                VStack(alignment: .leading, spacing: 1) {
                    let lines = live.diagnostics
                    Text(live.status + live.estimate)
                        .font(.callout).lineLimit(lines.isEmpty ? 2 : 1)
                        .help(live.status)
                    if !lines.isEmpty {
                        Button(lines[detailIndex % lines.count]) { detailIndex = (detailIndex + 1) % lines.count }
                            .font(.caption.monospacedDigit()).foregroundStyle(live.audio.limited ? coral : mint)
                            .lineLimit(1).minimumScaleFactor(0.75)
                            .help((lines + [live.audio.detail]).joined(separator: "\n"))
                    }
                }
                .frame(maxWidth: .infinity, minHeight: 32, alignment: .leading)
                if let track = layout.preview {
                    Color(white: 0.06)
                        .frame(height: layout.previewHeight)
                        .overlay {
                            if expanded {
                                VideoPreview(track: track)
                                    .id(ObjectIdentifier(track))
                                    .aspectRatio(layout.aspect, contentMode: .fit)
                                    .accessibilityLabel("Исходящее видео до кодирования")
                            }
                        }
                        .clipShape(RoundedRectangle(cornerRadius: 10))
                        .overlay(RoundedRectangle(cornerRadius: 10).stroke(.white.opacity(0.13)))
                        .help("Исходящий видеотрек до кодирования WebRTC")
                }
                HStack(spacing: cutout == .zero ? 5 : 8) {
                    if live.active {
                        control(live.muted ? "Включить микрофон" : "Выключить микрофон", live.muted ? "mic.slash.fill" : "mic.fill",
                                live.connected && !live.muted, live.toggleMute).disabled(!live.connected)
                        control(live.sharing || live.capturing ? "Остановить показ" : "Показать одно окно",
                                live.sharing ? "rectangle.on.rectangle.slash" : "display", live.sharing) {
                            if live.sharing || live.capturing { live.stopSharing() } else { live.share() }
                        }.disabled(!live.connected)
                        control(live.control || live.checking ? "Отключить управление" : "Управление Mac", "cursorarrow.click", live.control, live.toggleControl)
                            .disabled(!live.connected)
                        Spacer()
                        if live.canStop { stopTask.labelStyle(.iconOnly).fixedSize() }
                        control("Завершить разговор", "phone.down.fill", false, danger: true) { live.end() }
                    } else {
                        Button(action: live.start) {
                            Label("Начать разговор", systemImage: "mic.fill")
                                .font(.headline).frame(maxWidth: .infinity, minHeight: 36)
                                .background(mint, in: Capsule()).foregroundStyle(.black)
                        }
                    }
                }
                if live.connected {
                    HStack {
                        Button(live.profileShared ? "Отозвать профиль" : "Выбрать запись…", action: live.toggleProfile)
                            .foregroundStyle(live.profileShared ? mint : .secondary)
                        Spacer()
                        Button(live.audioPermission ? "Запретить звук" : "Запросы звука Mac", action: live.toggleAudioPermission)
                            .foregroundStyle(live.audioPermission ? mint : .secondary)
                            .help("Разрешить запросы на изменение звука Mac. Каждое действие требует подтверждения.")
                    }.font(.caption)
                    Text("Изменение доступа отменяет задание").font(.caption2).foregroundStyle(.secondary)
                } else {
                Text("Голос и выбранное окно передаются провайдеру Live. Сессия платная. Управление окном — отдельно, с подтверждением.")
                    .foregroundStyle(.secondary).font(.caption).lineLimit(3)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            .frame(width: full.width - 40)
            .opacity(expanded ? 1 : 0)
            .allowsHitTesting(expanded)
            .accessibilityHidden(!expanded)
        }
        .buttonStyle(.plain)
        .fixedSize()
        .frame(width: size.width, height: size.height, alignment: .top)
        .background(.black)
        .clipShape(shape)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .preferredColorScheme(.dark)
    }

    private var stopTask: some View {
        Button("Стоп", systemImage: "stop.circle.fill", action: live.cancel)
            .foregroundStyle(coral).font(.headline).help("Остановить задание")
    }

    private func control(_ title: String, _ symbol: String, _ enabled: Bool, danger: Bool = false,
                         _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Label(title, systemImage: symbol).labelStyle(.iconOnly)
                .font(.title3).frame(width: cutout == .zero ? 40 : 50, height: 36)
                .background(danger ? coral : (enabled ? mint : Color.white.opacity(0.16)), in: Capsule())
                .foregroundStyle(danger || enabled ? Color.black : Color.white)
        }.help(title).accessibilityValue(enabled ? "Включено" : "Выключено")
    }
}

@main
@MainActor
final class KodrikApp: NSObject, NSApplicationDelegate {
    private var panel: Notch?
    static func main() {
        let app = NSApplication.shared
        let delegate = KodrikApp()
        app.delegate = delegate
        app.setActivationPolicy(.accessory)
        RTCInitializeSSL()
        withExtendedLifetime(delegate) { app.run() }
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        if CommandLine.arguments.contains("--check-screen") {
            Task {
                let media = Media()
                do {
                    let size = try await media.captureDisplay(sender: nil)
                    media.close()
                    print("ScreenCaptureKit received a frame: \(size), stopped")
                    NSApp.terminate(nil)
                } catch {
                    media.close()
                    print("Capture cancelled or unavailable: \(error.localizedDescription)")
                    exit(1)
                }
            }
            return
        }
        panel = Notch()
        if CommandLine.arguments.contains("--self-test") {
            Task {
                do {
                    try await self.check()
                    print("Native panel, WebRTC and local authentication passed")
                    NSApp.terminate(nil)
                } catch {
                    print("Self-test failed: \(error)")
                    exit(1)
                }
            }
        } else {
            panel?.orderFrontRegardless()
            panel?.show(true)
            if let panel {
                let workspace = NSWorkspace.shared.notificationCenter
                for name in [NSWorkspace.didActivateApplicationNotification, NSWorkspace.activeSpaceDidChangeNotification] {
                    workspace.addObserver(panel, selector: #selector(Notch.followFocus(_:)), name: name, object: nil)
                }
                // Moving a window or cycling windows in one app sends no activation event.
                let timer = Timer(timeInterval: 0.5, target: panel, selector: #selector(Notch.followFocus(_:)), userInfo: nil, repeats: true)
                timer.tolerance = 0.1
                RunLoop.main.add(timer, forMode: .common)
            }
        }
    }
    private func check() async throws {
        let isolated = Live()
        guard !isolated.profileShared, !isolated.audioPermission else { throw URLError(.noPermissionsToReadFile) }
        isolated.connected = true
        isolated.toggleAudioPermission()
        guard isolated.audioPermission else { throw URLError(.badServerResponse) }
        isolated.end()
        guard !isolated.audioPermission, !isolated.profileShared else { throw URLError(.badServerResponse) }
        try LiveGoal.check()
        try LiveCoordinator.check()
        try VideoStats.check()
        try AudioStats.check()
        let pointer = AgentPointer()
        let position = CGPoint(x: 144, y: 112)
        pointer.indicate(position, guide: false)
        guard pointer.ignoresMouseEvents, !pointer.isKeyWindow,
              abs(pointer.frame.midX - position.x) < 1,
              abs(pointer.frame.midY + position.y - CGDisplayBounds(CGMainDisplayID()).height) < 1
        else { throw URLError(.badServerResponse) }
        pointer.clear()
        guard !pointer.isVisible else { throw URLError(.badServerResponse) }
        print("Non-activating pointer verified")
        guard let panel, let binary = Bundle.main.url(forAuxiliaryExecutable: "kodrik")
        else { throw URLError(.fileDoesNotExist) }
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: root) }
        func snapshot(_ name: String) throws {
            guard let dir = ProcessInfo.processInfo.environment["KODRIK_PREVIEW_DIR"],
                  let view = panel.contentView, let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return }
            view.cacheDisplay(in: view.bounds, to: rep)
            try rep.representation(using: .png, properties: [:])?.write(
                to: URL(fileURLWithPath: dir).appendingPathComponent(name + ".png"))
        }
        let screens = NSScreen.screens
        guard let primary = screens.first else { throw URLError(.resourceUnavailable) }
        for display in screens {
            let bounds = CGRect(x: display.frame.minX, y: primary.frame.maxY - display.frame.maxY,
                                width: display.frame.width, height: display.frame.height)
            guard Notch.screen(for: bounds, among: screens) == display else { throw URLError(.badURL) }
            panel.place(on: display)
            guard abs(panel.frame.midX - display.frame.midX) <= 1, abs(panel.frame.maxY - display.frame.maxY) <= 1
            else { throw URLError(.badURL) }
            let width = panel.frame.width
            panel.show(true)
            guard panel.frame.width == width + 84, abs(panel.frame.maxY - display.frame.maxY) <= 1
            else { throw URLError(.badURL) }
            let normal = panel.frame
            let video = autoreleasepool { ScreenVideo(factory: RTCPeerConnectionFactory()) }
            guard video.capturer.delegate != nil else { throw URLError(.cannotConnectToHost) }
            panel.live.onPreview(video.track, CGSize(width: 2560, height: 1440))
            panel.contentView?.layoutSubtreeIfNeeded()
            guard panel.frame.height > normal.height, panel.frame.maxY == normal.maxY,
                  panel.frame.width == normal.width else { throw URLError(.badServerResponse) }
            panel.live.onPreview(nil, .zero)
            guard panel.frame == normal else { throw URLError(.badServerResponse) }
            print("Display placement verified: \(width) → \(panel.frame)")
            if display.safeAreaInsets.top == 0 {
                panel.live.active = true
                panel.live.working = true
                panel.live.sharing = true
                panel.contentView?.layoutSubtreeIfNeeded()
                try snapshot("external")
                panel.live.end()
            }
            panel.show(false)
        }
        panel.place(on: screens.first(where: { $0.safeAreaInsets.top > 0 }) ?? primary)
        for name in ["closed","open","active","working"] {
            if name == "active" {
                panel.live.active = true
                panel.live.connected = true
                panel.live.working = true
                panel.live.sharing = true
                panel.live.control = true
                panel.live.status = "Выполняю задание…"
            }
            panel.show(name == "open" || name == "active")
            panel.contentView?.layoutSubtreeIfNeeded()
            if let display = NSScreen.screens.first(where: { $0.safeAreaInsets.top > 0 }) {
                guard abs(panel.frame.maxY - display.frame.maxY) <= 1,
                      panel.frame.minY <= display.frame.maxY - display.safeAreaInsets.top,
                      abs(panel.frame.midX - display.frame.midX) <= 1 else { throw URLError(.badURL) }
                print("Notch alignment verified: \(panel.frame)")
            }
            guard let view = panel.contentView, view.bounds.width > 180, view.bounds.height > 0
            else { throw URLError(.cannotDecodeContentData) }
            try snapshot(name)
        }
        if ProcessInfo.processInfo.environment["KODRIK_PREVIEW_DIR"] != nil {
            panel.live.end()
            let compact = panel.frame
            panel.ignoresMouseEvents = true
            panel.orderFrontRegardless()
            try await Task.sleep(for: .milliseconds(100))
            panel.show(true)
            for step in 1...8 {
                try await Task.sleep(for: .milliseconds(50))
                try snapshot("motion-\(step)")
            }
            guard panel.frame.height > compact.height, panel.frame.maxY == compact.maxY else {
                print("Expected expansion from \(compact), got \(panel.frame)")
                throw URLError(.cannotDecodeContentData)
            }
            panel.show(false)
            for _ in 0..<30 {
                if panel.frame == compact { break }
                try await Task.sleep(for: .milliseconds(50))
            }
            guard panel.frame == compact else {
                print("Expected compact bounds \(compact), got \(panel.frame)")
                throw URLError(.cannotDecodeContentData)
            }
            panel.orderOut(nil)
            print("Panel returned to compact bounds")
        }
        guard Endpoint("KODRIK_LIVE_ENDPOINT http://example.org:8080/#" + UUID().uuidString) == nil
        else { throw URLError(.badURL) }
        let link = Media()
        defer { link.close() }
        let offer = try await link.offer()
        guard ["m=audio ", "m=video ", "H264/", "m=application "].allSatisfy(offer.contains)
        else { throw URLError(.badServerResponse) }
        let config = "[gateway]\n[provider.primary]\ntype='openai'\nmodel='test'\napi_key='fixture'\napi_base='http://127.0.0.1:1'\n[model.live]\nmodel='voice-test'\n[model.live.rates]\nusd_per_minute=0.1"
        try config.write(to: root.appendingPathComponent("config.toml"), atomically: true, encoding: .utf8)
        let child = Process()
        child.executableURL = binary
        child.arguments = try Live.bridgeArguments(["--data-dir", root.path])
        child.environment = ["HOME":root.path]
        let pipe = Pipe()
        child.standardOutput = pipe
        try child.run()
        defer { if child.isRunning { child.terminate() } }
        for try await line in pipe.fileHandleForReading.bytes.lines {
            guard let endpoint = Endpoint(line) else { continue }
            let (_, rootResponse) = try await URLSession.shared.data(from: URL(string: endpoint.origin + "/")!)
            guard (rootResponse as? HTTPURLResponse)?.statusCode == 404 else { throw URLError(.badServerResponse) }
            let ws = endpoint.socket()
            defer { ws.cancel(with: .normalClosure, reason: nil) }
            try await ws.send(.string(#"{"token":"wrong","sdp":"invalid"}"#))
            guard case let .string(response) = try await ws.receive(), response.contains("403")
            else { throw URLError(.userAuthenticationRequired) }
            let authenticated = endpoint.socket()
            defer { authenticated.cancel(with: .normalClosure, reason: nil) }
            try await authenticated.send(.string("{\"token\":\"\(endpoint.token)\",\"sdp\":\"invalid\"}"))
            guard case let .string(rejected) = try await authenticated.receive(), rejected.contains("400")
            else { throw URLError(.badServerResponse) }
            return
        }
        throw URLError(.cannotConnectToHost)
    }
    func applicationDidChangeScreenParameters(_ notification: Notification) { panel?.place() }
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        panel?.orderFrontRegardless()
        panel?.show(true)
        return true
    }

    func applicationWillTerminate(_ notification: Notification) { panel?.live.end() }
}
