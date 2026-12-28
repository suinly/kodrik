import AppKit
import ScreenCaptureKit
import WebRTC

// Explicit window selection grants access for one share.
@MainActor
private final class WindowPicker: NSObject, SCContentSharingPickerObserver {
    private var pending: CheckedContinuation<SCContentFilter, Error>?

    func select() async throws -> SCContentFilter {
        let picker = SCContentSharingPicker.shared
        var options = SCContentSharingPickerConfiguration()
        options.allowedPickerModes = [.singleWindow]
        options.allowsChangingSelectedContent = false
        picker.defaultConfiguration = options
        picker.add(self)
        picker.isActive = true
        return try await withCheckedThrowingContinuation { continuation in
            pending = continuation
            picker.present(using: .window)
        }
    }

    func close() {
        let picker = SCContentSharingPicker.shared
        picker.remove(self)
        picker.isActive = false
        finish(.failure(CancellationError()))
    }

    private func finish(_ result: Result<SCContentFilter, Error>) {
        let continuation = pending
        pending = nil
        continuation?.resume(with: result)
    }

    nonisolated func contentSharingPicker(_ picker: SCContentSharingPicker, didCancelFor stream: SCStream?) {
        Task { @MainActor in finish(.failure(CancellationError())) }
    }
    nonisolated func contentSharingPicker(_ picker: SCContentSharingPicker, didUpdateWith filter: SCContentFilter,
                                           for stream: SCStream?) {
        guard stream == nil else { return }
        Task { @MainActor in finish(.success(filter)) }
    }
    nonisolated func contentSharingPickerStartDidFailWithError(_ error: Error) {
        Task { @MainActor in finish(.failure(error)) }
    }
}

// RTCVideoCapturer holds its delegate weakly. Keep the source alive for the share.
struct ScreenVideo {
    let source: RTCVideoSource
    let capturer: RTCVideoCapturer
    let track: RTCVideoTrack

    init(factory: RTCPeerConnectionFactory) {
        source = factory.videoSource(forScreenCast: true)
        capturer = RTCVideoCapturer(delegate: source)
        track = factory.videoTrack(with: source, trackId: "screen")
    }

    func send(_ frame: RTCVideoFrame) {
        source.capturer(capturer, didCapture: frame)
    }
}

// All callbacks into the panel run on the main queue.
final class Media: NSObject, RTCPeerConnectionDelegate, RTCDataChannelDelegate, SCStreamOutput, SCStreamDelegate {
    private let factory = RTCPeerConnectionFactory(encoderFactory: RTCDefaultVideoEncoderFactory(),
                                                    decoderFactory: RTCDefaultVideoDecoderFactory())
    private var peer: RTCPeerConnection?
    private var channel: RTCDataChannel?
    private var microphone: RTCAudioTrack?
    private var reconnect: Task<Void, Never>?
    private var videoLimited = false
    private var video: RTCRtpTransceiver?
    private var stream: SCStream?
    private var output: ScreenVideo?
    var previewTrack: RTCVideoTrack? { output?.track }
    private let videoQueue = DispatchQueue(label: "kodrik.screen", qos: .userInitiated)
    private var latest: CVPixelBuffer?
    private var captured = 0
    private var lastFrame: CVPixelBuffer? { videoQueue.sync { latest } }
    private var primary: CGDirectDisplayID?
    private var picker: WindowPicker?
    var onEvent: (Data) -> Void = { _ in }
    var onError: (String) -> Void = { _ in }
    var onScreenEnd: () -> Void = {}

    @MainActor func offer() async throws -> String {
        let config = RTCConfiguration()
        config.sdpSemantics = .unifiedPlan
        config.enableDscp = true
        let constraints = RTCMediaConstraints(mandatoryConstraints: nil, optionalConstraints: nil)
        guard let pc = factory.peerConnection(with: config, constraints: constraints, delegate: self)
        else { throw URLError(.cannotConnectToHost) }
        peer = pc
        let mic = factory.audioTrack(withTrackId: "mic")
        microphone = mic
        if let voice = pc.add(mic, streamIds: ["voice"]) {
            let parameters = voice.parameters
            for encoding in parameters.encodings {
                encoding.bitratePriority = 4
                encoding.networkPriority = .high
            }
            voice.parameters = parameters
        }
        let settings = RTCRtpTransceiverInit()
        settings.direction = .sendOnly
        video = pc.addTransceiver(of: .video, init: settings)
        channel = pc.dataChannel(forLabel: "oai-events", configuration: RTCDataChannelConfiguration())
        channel?.delegate = self
        let offer = try await pc.offer(for: constraints)
        try await pc.setLocalDescription(offer)
        for _ in 0..<100 {
            if pc.iceGatheringState == .complete { break }
            try await Task.sleep(nanoseconds: 50_000_000)
        }
        guard pc.iceGatheringState == .complete, let sdp = pc.localDescription?.sdp
        else { throw URLError(.timedOut) }
        return sdp
    }

    @MainActor func answer(_ sdp: String) async throws {
        try await peer?.setRemoteDescription(RTCSessionDescription(type: .answer, sdp: sdp))
    }

    func mute(_ muted: Bool) { microphone?.isEnabled = !muted }

    func send(_ data: Data) {
        if channel?.sendData(RTCDataBuffer(data: data, isBinary: false)) != true {
            onError("Канал GPT-Live недоступен")
        }
    }

    @MainActor func share() async throws -> CGSize {
        var direction = RTCRtpTransceiverDirection.inactive
        guard let video, video.currentDirection(&direction), direction == .sendOnly
        else { throw URLError(.unsupportedURL) }
        return try await captureDisplay(sender: video.sender)
    }

    // The local screen check follows the same capture path without a WebRTC sender.
    @MainActor func captureDisplay(sender: RTCRtpSender?) async throws -> CGSize {
        let selection = WindowPicker()
        picker = selection
        let filter = try await selection.select()
        return try await capture(filter, sender: sender)
    }

    @MainActor private func capture(_ filter: SCContentFilter, sender: RTCRtpSender?) async throws -> CGSize {
        try Task.checkCancellation()
        guard filter.style == .window, filter.contentRect.width > 0, filter.contentRect.height > 0
        else { throw URLError(.resourceUnavailable) }
        let main = CGMainDisplayID()
        let config = SCStreamConfiguration()
        let size = filter.contentRect.size
        // One video pixel per desktop point, independent of Retina backing scale.
        config.width = Int(size.width.rounded())
        config.height = Int(size.height.rounded())
        config.minimumFrameInterval = CMTime(value: 1, timescale: 30)
        config.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        config.showsCursor = true
        config.capturesAudio = false
        let capture = SCStream(filter: filter, configuration: config, delegate: self)
        try capture.addStreamOutput(self, type: .screen, sampleHandlerQueue: videoQueue)
        let outgoing = sender.map { _ in ScreenVideo(factory: factory) }
        if let sender, let outgoing {
            sender.track = outgoing.track
            configureVideo(sender, limited: videoLimited)
        }
        videoQueue.sync {
            primary = main
            stream = capture
            output = outgoing
            captured = 0
        }
        try await capture.startCapture()
        if Task.isCancelled || capture !== stream {
            try? await capture.stopCapture()
            throw CancellationError()
        }
        for _ in 0..<50 {
            if lastFrame != nil { break }
            try await Task.sleep(for: .milliseconds(100))
        }
        guard let lastFrame else { throw URLError(.timedOut) }
        return CGSize(width: CVPixelBufferGetWidth(lastFrame), height: CVPixelBufferGetHeight(lastFrame))
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer, of type: SCStreamOutputType) {
        guard stream === self.stream, sample.isValid else { return }
        guard CGMainDisplayID() == primary else {
            DispatchQueue.main.async { if stream === self.stream { self.onScreenEnd() } }
            return
        }
        guard let buffer = sample.imageBuffer,
              let info = (CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false)
                as? [[SCStreamFrameInfo: Any]])?.first,
              let status = info[.status] as? Int, status == SCFrameStatus.complete.rawValue else { return }
        latest = buffer
        captured += 1
        guard let output else { return }
        let frame = RTCVideoFrame(buffer: Self.outgoing(buffer), rotation: ._0,
                                  timeStampNs: Int64(sample.presentationTimeStamp.seconds * 1e9))
        output.send(frame)
    }

    // Materialize the resize. Metal and H.264 can crop a larger backing buffer to the adapted dimensions.
    static func outgoing(_ buffer: CVPixelBuffer) -> any RTCI420BufferProtocol {
        let w = CVPixelBufferGetWidth(buffer), h = CVPixelBufferGetHeight(buffer)
        let scale = min(1, 1280 / Double(w), 720 / Double(h))
        return RTCCVPixelBuffer(pixelBuffer: buffer,
            adaptedWidth: Int32(Double(w) * scale / 2) * 2,
            adaptedHeight: Int32(Double(h) * scale / 2) * 2,
            cropWidth: Int32(w), cropHeight: Int32(h), cropX: 0, cropY: 0).toI420()
    }

    func checkVideoSize() throws {
        guard let lastFrame else { throw URLError(.badServerResponse) }
        let frame = Self.outgoing(lastFrame)
        guard frame.width > 0, frame.height > 0, frame.width <= 1280, frame.height <= 720
        else { throw URLError(.badServerResponse) }
        print("WebRTC input: \(frame.width)×\(frame.height)")
    }

    private func configureVideo(_ sender: RTCRtpSender, limited: Bool) {
        let parameters = sender.parameters
        parameters.degradationPreference = NSNumber(value: RTCDegradationPreference.maintainFramerate.rawValue)
        for encoding in parameters.encodings {
            encoding.maxBitrateBps = limited ? 600_000 : 1_800_000
            encoding.maxFramerate = limited ? 12 : 30
            encoding.networkPriority = .low
        }
        sender.parameters = parameters
    }

    @MainActor func protectAudio(_ limited: Bool) {
        guard limited != videoLimited else { return }
        videoLimited = limited
        if let sender = video?.sender, output != nil { configureVideo(sender, limited: limited) }
    }

    @MainActor func stats() async -> (AudioStats?, VideoStats?) {
        guard let peer else { return (nil, nil) }
        let current = stream
        let report = await peer.statistics()
        let audio = report.statistics.values.first {
            $0.type == "inbound-rtp" && $0.values["kind"] as? String == "audio"
        }.flatMap { AudioStats($0.values) }
        guard let current, current === stream else { return (audio, nil) }
        return (audio, VideoStats.read(report, captured: videoQueue.sync { captured }))
    }

    @MainActor func stopScreen() {
        picker?.close()
        picker = nil
        let old = stream
        videoQueue.sync {
            stream = nil
            latest = nil
            output = nil
            primary = nil
        }
        video?.sender.track = nil
        old?.stopCapture { _ in }
    }

    @MainActor func close() {
        stopScreen()
        reconnect?.cancel()
        microphone?.isEnabled = false
        channel?.delegate = nil
        channel?.close()
        peer?.delegate = nil
        peer?.close()
        peer = nil
        video = nil
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        DispatchQueue.main.async { if stream === self.stream { self.onScreenEnd() } }
    }
    func dataChannel(_ dataChannel: RTCDataChannel, didReceiveMessageWith buffer: RTCDataBuffer) {
        DispatchQueue.main.async { self.onEvent(buffer.data) }
    }
    func dataChannelDidChangeState(_ channel: RTCDataChannel) {
        if channel.readyState == .closed { DispatchQueue.main.async { self.onError("Разговор завершён") } }
    }
    func peerConnection(_ pc: RTCPeerConnection, didChange state: RTCPeerConnectionState) {
        DispatchQueue.main.async { [weak self] in
            guard let self, pc === self.peer else { return }
            self.reconnect?.cancel()
            if state == .failed { self.onError("Связь прервана") }
            if state == .disconnected {
                self.reconnect = Task { @MainActor [weak self] in
                    try? await Task.sleep(for: .seconds(5))
                    guard !Task.isCancelled, let self, pc === self.peer, pc.connectionState == .disconnected else { return }
                    self.onError("Связь прервана")
                }
            }
        }
    }
    func peerConnection(_ pc: RTCPeerConnection, didChange state: RTCSignalingState) {}
    func peerConnection(_ pc: RTCPeerConnection, didChange state: RTCIceConnectionState) {}
    func peerConnection(_ pc: RTCPeerConnection, didChange state: RTCIceGatheringState) {}
    func peerConnection(_ pc: RTCPeerConnection, didAdd stream: RTCMediaStream) {}
    func peerConnection(_ pc: RTCPeerConnection, didRemove stream: RTCMediaStream) {}
    func peerConnectionShouldNegotiate(_ pc: RTCPeerConnection) {}
    func peerConnection(_ pc: RTCPeerConnection, didGenerate candidate: RTCIceCandidate) {}
    func peerConnection(_ pc: RTCPeerConnection, didRemove candidates: [RTCIceCandidate]) {}
    func peerConnection(_ pc: RTCPeerConnection, didOpen channel: RTCDataChannel) {}
}
