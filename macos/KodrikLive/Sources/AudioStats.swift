import Foundation
import WebRTC

// Receiver counters describe transport and concealment, not what the listener heard.
struct AudioStats {
    let source: String
    let received, lost, concealed, events, emitted: Int
    let jitter, buffer: Double

    init?(_ values: [String: NSObject]) {
        guard let received = values["packetsReceived"] as? Int,
              let lost = values["packetsLost"] as? Int,
              let jitter = values["jitter"] as? Double else { return nil }
        source = values["ssrc"]?.description ?? ""
        self.received = received
        self.lost = lost
        self.jitter = jitter
        concealed = values["concealedSamples"] as? Int ?? 0
        events = values["concealmentEvents"] as? Int ?? 0
        emitted = values["jitterBufferEmittedCount"] as? Int ?? 0
        buffer = values["jitterBufferDelay"] as? Double ?? 0
    }

    struct Monitor {
        private var previous: AudioStats?
        private var recovery = 0
        var limited: Bool { recovery > 0 }
        private(set) var summary = ""
        private(set) var detail = ""

        mutating func record(_ sample: AudioStats) {
            defer { previous = sample }
            guard let old = previous, old.source == sample.source, sample.received >= old.received else {
                self = Monitor()
                return
            }
            let lost = max(0, sample.lost - old.lost)
            let packets = sample.received - old.received + lost
            let missing = max(0, sample.concealed - old.concealed)
            let gaps = max(0, sample.events - old.events)
            let count = sample.emitted - old.emitted
            let delay = count > 0 ? String(Int((max(0, sample.buffer - old.buffer) * 1000 / Double(count)).rounded())) : "—"
            let jitter = Int((sample.jitter * 1000).rounded())
            // Reduce competition from screen sharing, then wait for eight healthy samples.
            if lost >= 2 || (count > 0 && missing * 100 >= count * 3) || (packets > 0 && jitter >= 60) {
                recovery = 8
            } else if packets > 0 {
                recovery = max(0, recovery - 1)
            }
            summary = "Звук · потери \(lost)/\(packets) · джиттер \(jitter) мс"
            detail = "Буфер \(delay) мс · маскировка пропусков \(gaps) · восстановлено отсчётов \(missing)"
        }
    }

    static func check() throws {
        func sample(_ n: Int, lost: Int) throws -> Self {
            guard let value = Self(["ssrc":1 as NSNumber, "packetsReceived":NSNumber(value:n*50),
                                    "packetsLost":NSNumber(value:lost), "jitter":0.012 as NSNumber,
                                    "jitterBufferDelay":NSNumber(value:n*2),
                                    "jitterBufferEmittedCount":NSNumber(value:n*100)]) else { throw URLError(.badServerResponse) }
            return value
        }
        var m = Monitor()
        m.record(try sample(0, lost:0))
        m.record(try sample(1, lost:2))
        guard m.limited, m.detail.contains("20 мс"), m.summary.contains("12 мс") else { throw URLError(.badServerResponse) }
        for i in 2...9 { m.record(try sample(i, lost:2)) }
        guard !m.limited else { throw URLError(.badServerResponse) }
    }
}
