import AppKit
import AVFoundation
import Observation
import WebRTC

typealias Event = [String: Any]

struct Endpoint {
    let origin: String
    let token: String
    init?(_ line: String) {
        let prefix = "KODRIK_LIVE_ENDPOINT "
        guard line.hasPrefix(prefix), let url = URL(string: String(line.dropFirst(prefix.count))),
              url.scheme == "http", url.host == "127.0.0.1", let port = url.port,
              let fragment = url.fragment, UUID(uuidString: fragment) != nil else { return nil }
        origin = "http://127.0.0.1:\(port)"
        token = fragment
    }

    func socket() -> URLSessionWebSocketTask {
        var request = URLRequest(url: URL(string: origin.replacingOccurrences(of: "http:", with: "ws:") + "/live")!)
        request.setValue(origin, forHTTPHeaderField: "Origin")
        let task = URLSession.shared.webSocketTask(with: request)
        task.resume()
        return task
    }
}

@MainActor
@Observable final class Live {
    var status = "Готов к разговору"
    var active = false
    var connected = false
    var muted = false
    var sharing = false
    var capturing = false
    var checking = false
    var control = false
    var working = false
    var videoLines: [String] = []
    private(set) var audio = AudioStats.Monitor()
    private var monitoring: Task<Void, Never>?
    var diagnostics: [String] {
        var lines = videoLines
        if !audio.summary.isEmpty { lines.append(audio.summary + (sharing && audio.limited ? " · ↓ видео" : "")) }
        return lines
    }
    var onPreview: (RTCVideoTrack?, CGSize) -> Void = { _, _ in }
    var canStop: Bool { working || control || checking }
    private var started: TimeInterval?
    private var rate: Double?
    private(set) var estimate = ""
    private(set) var profileShared = false
    private(set) var audioPermission = false
    private var previewPending = false
    private var prompt: NSAlert?
    private var target = ""
    private var stopBuffer = ""
    private var cancelling = false
    private var call: Task<Void, Never>?
    private var screen: Task<Void, Never>?
    private var timeout: Task<Void, Never>?
    private var server: Process?
    private var media: Media?
    private var socket: URLSessionWebSocketTask?
    func start() {
        guard !active else { return }
        estimate = ""
        active = true
        status = "Подготовка микрофона…"
        call = Task { [self] in
            let granted: Bool
            switch AVCaptureDevice.authorizationStatus(for: .audio) {
            case .authorized: granted = true
            case .notDetermined: granted = await AVCaptureDevice.requestAccess(for: .audio)
            default: granted = false
            }
            guard !Task.isCancelled else { return }
            guard granted else { return end("Разрешите микрофон в настройках macOS") }
            status = "Подключаюсь…"
            timeout = Task {
                try? await Task.sleep(for: .seconds(45))
                if !Task.isCancelled && !connected { end("Время подключения истекло") }
            }
            do {
                let endpoint = try await launch()
                try Task.checkCancellation()
                let link = Media()
                media = link
                link.onEvent = { [weak self, weak link] data in
                    if let self, let link, self.media === link { self.receiveVoice(data) }
                }
                link.onError = { [weak self, weak link] message in
                    if let self, let link, self.media === link { self.end(message) }
                }
                link.onScreenEnd = { [weak self, weak link] in
                    if let self, let link, self.media === link { self.stopSharing() }
                }
                let sdp = try await link.offer()
                try Task.checkCancellation()
                let ws = endpoint.socket()
                socket = ws
                send(["token":endpoint.token, "sdp":sdp, "video":true])
                while !Task.isCancelled {
                    let packet = try await ws.receive()
                    try Task.checkCancellation()
                    guard case let .string(text) = packet,
                          let event = try JSONSerialization.jsonObject(with: Data(text.utf8)) as? Event else { continue }
                    if let error = event["error"] as? Int {
                        return end(error == 401 ? "Проверьте ключ провайдера Live в config.toml" : "Ошибка GPT-Live · \(error)")
                    }
                    if let answer = event["sdp"] as? String {
                        rate = event["usd_per_minute"] as? Double
                        try await link.answer(answer)
                    }
                    else { receiveLocal(event, text) }
                }
            } catch {
                if !Task.isCancelled { end("Нет связи. Проверьте конфигурацию Kodrik и сеть.") }
            }
        }
    }

    static func bridgeArguments(_ arguments: [String]) throws -> [String] {
        var args = ["live", "--bridge"]
        if let index = arguments.firstIndex(of: "--data-dir") {
            guard let path = arguments.dropFirst(index + 1).first, !path.isEmpty else { throw URLError(.badURL) }
            args += ["--data-dir", path]
        }
        return args
    }

    private func launch() async throws -> Endpoint {
        let child = Process()
        guard let binary = Bundle.main.url(forAuxiliaryExecutable: "kodrik") else { throw URLError(.fileDoesNotExist) }
        child.executableURL = binary
        child.arguments = try Self.bridgeArguments(CommandLine.arguments)
        let output = Pipe()
        child.standardOutput = output
        try child.run()
        server = child
        for try await line in output.fileHandleForReading.bytes.lines {
            if let endpoint = Endpoint(line) { return endpoint }
        }
        throw URLError(.cannotConnectToHost)
    }

    private func send(_ event: Event) {
        guard let socket, let data = try? JSONSerialization.data(withJSONObject: event) else { return }
        socket.send(.string(String(decoding: data, as: UTF8.self))) { [weak self, weak socket] error in
            if error != nil { Task { @MainActor in
                if let self, let socket, self.socket === socket { self.end("Связь с Kodrik потеряна") }
            } }
        }
    }

    private func report(_ content: String, delegation: String? = nil) {
        guard connected, let data = try? JSONSerialization.data(withJSONObject: [
            "type":"session.thinking.append", "event_id":UUID().uuidString,
            "delegation_id":(delegation as Any?) ?? NSNull(), "content":content] as Event) else { return }
        media?.send(data)
    }

    private func receiveVoice(_ data: Data) {
        guard var event = try? JSONSerialization.jsonObject(with: data) as? Event,
              let type = event["type"] as? String else { return }
        for key in ["mac_frame","live_goal","prepared","preparation_state","corrected"] { event.removeValue(forKey: key) }
        switch type {
        case "session.started":
            started = ProcessInfo.processInfo.systemUptime
            connected = true
            monitorMedia()
            timeout?.cancel()
            status = "Слушаю"
        case "session.closed": end("Сессия GPT-Live завершена")
        case "error":
            guard connected else { end("GPT-Live не удалось начать разговор"); return }
            let code = (event["error"] as? Event)?["code"] as? String
            status = "Ошибка GPT-Live · " + (code ?? "событие отклонено")
        case "session.input_transcript.delta":
            if working || control, let delta = event["delta"] as? String {
                stopBuffer = String((stopBuffer + delta).suffix(80))
                if stopBuffer.range(of: #"(?i)\b(стоп|остановись|отмена|stop)\b"#, options: .regularExpression) != nil {
                    cancel()
                    return
                }
            }
            send(event)
        case "session.output_transcript.delta", "session.delegation.created": send(event)
        default: break
        }
    }

    func toggleAudioPermission() {
        guard connected else { return }
        audioPermission.toggle()
        send(["type":"mac_permission", "enabled":audioPermission])
    }

    func toggleProfile() {
        guard connected else { return }
        if profileShared || previewPending {
            profileShared = false
            previewPending = false
            send(["type":"profile_select", "indices":[Int]()])
        } else {
            previewPending = true
            send(["type":"profile_preview"])
        }
    }

    private func confirmAudio(_ id: String, muted: Bool) {
        guard prompt == nil else { return }
        let alert = NSAlert()
        prompt = alert
        alert.messageText = muted ? "Выключить звук Mac?" : "Включить звук Mac?"
        alert.informativeText = "Изменится системный звук, а не микрофон. Подтверждение действует 30 секунд."
        alert.addButton(withTitle: "Отмена")
        alert.addButton(withTitle: "Разрешить раз")
        NSApp.activate()
        let response = alert.runModal()
        guard prompt === alert, connected, audioPermission else { return }
        prompt = nil
        send(["type":"mac_confirm", "id":id, "allow":response == .alertSecondButtonReturn])
    }

    private func choose(_ title: String, _ options: [String], id: String? = nil, profile: Bool = false) {
        if profile && options.isEmpty { status = "Нет доступных записей профиля"; return }
        if profile && prompt != nil { return }
        guard !options.isEmpty, prompt == nil else { toggleControl(); return }
        let alert = NSAlert()
        prompt = alert
        alert.messageText = title
        alert.informativeText = profile ? "Выбранная запись будет доступна модели Classic до отзыва или конца звонка. Ответ может попасть к провайдеру Live. Уже отправленные данные вернуть нельзя." : id == nil ? "CuaDriver прочитает элементы выбранного окна локально. Каждое действие требует подтверждения." : target
        let picker = NSPopUpButton(frame: NSRect(x: 0, y: 0, width: 360, height: 28))
        picker.addItem(withTitle: "Выберите элемент…")
        for (i, label) in options.enumerated() { picker.addItem(withTitle: "\(i+1). \(label)") }
        alert.accessoryView = picker
        alert.addButton(withTitle: "Отмена")
        alert.addButton(withTitle: profile ? "Поделиться записью" : id == nil ? "Выбрать окно" : "Разрешить раз")
        NSApp.activate()
        let response = alert.runModal()
        guard prompt === alert else { return }
        prompt = nil
        let index = picker.indexOfSelectedItem - 1
        guard response == .alertSecondButtonReturn, options.indices.contains(index) else {
            if profile { return }
            if id == nil { toggleControl() } else { cancel() }
            return
        }
        if profile {
            profileShared = true
            send(["type":"profile_select", "indices":[index]])
            return
        }
        if let id { send(["type":"window_confirm", "id":id, "index":index]) }
        else { send(["type":"window_select", "index":index]) }
    }

    private func dismiss() {
        if let alert = prompt, NSApp.modalWindow === alert.window { NSApp.abortModal() }
        prompt = nil
    }

    private func receiveLocal(_ event: Event, _ text: String) {
        switch event["type"] as? String {
        case "profile" where connected && previewPending:
            previewPending = false
            choose("Запись профиля", event["entries"] as? [String] ?? [], profile: true)
        case "mac_request" where connected && audioPermission && !cancelling:
            if let id = event["id"] as? String, let muted = event["muted"] as? Bool {
                confirmAudio(id, muted: muted)
            }
        case "mac_result": status = event["ok"] as? Bool == true ? "Проверьте звук Mac" : "Звук не изменён"
        case "windows" where checking:
            choose("Управление окном", event["titles"] as? [String] ?? [])
        case "window_selected" where checking:
            guard let title = event["title"] as? String else { return }
            target = title
            checking = false
            control = true
            status = "Управление: " + title
        case "window_request" where control && !cancelling:
            guard let id = event["id"] as? String, let action = event["action"] as? String else { return }
            choose(action, event["choices"] as? [String] ?? [], id: id)
        case "window_reset", "window_error":
            dismiss()
            control = false
            checking = false
            target = ""
            status = "Управление остановлено. Проверьте окно и CuaDriver."
        case "window_result": status = "Проверьте результат в окне"
        case "working":
            working = true
            stopBuffer = ""
            status = "Выполняю задание…"
        case "idle":
            working = false
            if event["control"] as? Bool == true { cancelling = false }
            if status == "Выполняю задание…" { status = "Слушаю" }
        case "session.commentary.append" where !cancelling: media?.send(Data(text.utf8))
        default: break
        }
    }

    func toggleMute() {
        muted.toggle()
        media?.mute(muted)
    }

    private func monitorMedia() {
        monitoring?.cancel()
        monitoring = Task { [weak self] in
            var previous: VideoStats?
            while !Task.isCancelled {
                guard let link = self?.media else { return }
                let (sound, video) = await link.stats()
                guard !Task.isCancelled, let self, self.media === link else { return }
                if let started, let rate {
                    estimate = String(format: " · ≈ $%.4f", (ProcessInfo.processInfo.systemUptime - started) * rate / 60)
                }
                if let sound {
                    self.audio.record(sound)
                    link.protectAudio(self.audio.limited)
                }
                if self.sharing, let previous, let video {
                    self.videoLines = video.lines(since: previous)
                } else {
                    self.videoLines = []
                }
                previous = video
                try? await Task.sleep(for: .seconds(1))
            }
        }
    }

    func share() {
        guard connected, let media, !capturing, !sharing else { return }
        capturing = true
        status = "Выберите окно…"
        screen = Task {
            do {
                let size = try await media.share()
                guard !Task.isCancelled else { return }
                onPreview(media.previewTrack, size)
                capturing = false
                sharing = true
                status = "Идёт показ выбранного окна"
            } catch {
                if !Task.isCancelled {
                    stopSharing()
                    switch error {
                    case is CancellationError: status = "Выбор экрана отменён"
                    case URLError.unsupportedURL: status = "GPT-Live не согласовал видеоканал"
                    case URLError.timedOut: status = "Экран выбран, но macOS не передала кадры"
                    default: status = "Не удалось показать экран · \((error as NSError).localizedDescription)"
                    }
                }
            }
        }
    }

    func toggleControl() {
        guard connected else { return }
        if control || checking {
            dismiss()
            control = false
            checking = false
            target = ""
            send(["type":"window_stop"])
            status = "Управление выключено"
        } else {
            checking = true
            status = "Получаю список окон…"
            send(["type":"window_list"])
        }
    }

    func stopSharing() {
        screen?.cancel()
        onPreview(nil, .zero)
        videoLines = []
        screen = nil
        media?.stopScreen()
        if sharing { report("Screen sharing stopped. Previous frames are out of date.") }
        sharing = false
        capturing = false
        status = "Показ остановлен"
    }

    func cancel() {
        previewPending = false
        dismiss()
        if checking { toggleControl(); return }
        stopBuffer = ""
        cancelling = true
        checking = false
        send(["type":"cancel"])
        status = "Задание остановлено"
    }

    func end(_ message: String = "Разговор завершён") {
        dismiss()
        audioPermission = false
        profileShared = false
        previewPending = false
        target = ""
        started = nil
        rate = nil
        stopBuffer = ""
        timeout?.cancel()
        monitoring?.cancel()
        monitoring = nil
        audio = AudioStats.Monitor()
        call?.cancel()
        screen?.cancel()
        onPreview(nil, .zero)
        videoLines = []
        if let socket { socket.cancel(with: .goingAway, reason: nil) }
        socket = nil
        media?.close()
        media = nil
        if let server, server.isRunning { server.terminate() }
        server = nil
        active = false
        muted = false
        connected = false
        sharing = false
        capturing = false
        checking = false
        control = false
        working = false
        cancelling = false
        status = message
    }
}
