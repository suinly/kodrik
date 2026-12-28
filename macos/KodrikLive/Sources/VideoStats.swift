import Foundation
import WebRTC

struct VideoStats {
    let time: Double
    let captured, sent, bytes: Int
    let encoded: Int?
    let encodeTime, rtt: Double?
    let size: String
    var limitation: String = ""

    static func read(_ report: RTCStatisticsReport, captured: Int) -> Self? {
        let entries = report.statistics
        guard let video = entries.values.first(where: {
            $0.type == "outbound-rtp" && $0.values["kind"] as? String == "video"
        }) else { return nil }
        let values = video.values
        guard let sent = values["framesSent"] as? Int, let bytes = values["bytesSent"] as? Int else { return nil }
        let transport = entries[values["transportId"] as? String ?? ""]
        let pair = entries[transport?.values["selectedCandidatePairId"] as? String ?? ""]
        let remote = entries[values["remoteId"] as? String ?? ""]
        let rtt = pair?.values["currentRoundTripTime"] as? Double ?? remote?.values["roundTripTime"] as? Double
        var size = "—"
        if let w = values["frameWidth"] as? Int, let h = values["frameHeight"] as? Int {
            size = "\(w)×\(h)"
        }
        let reason: String
        switch values["qualityLimitationReason"] as? String {
        case "bandwidth": reason = " · сеть"
        case "cpu": reason = " · CPU"
        case "other": reason = " · другое"
        default: reason = ""
        }
        return Self(time: video.timestamp_us / 1e6, captured: captured, sent: sent, bytes: bytes,
                    encoded: values["framesEncoded"] as? Int, encodeTime: values["totalEncodeTime"] as? Double,
                    rtt: rtt, size: size, limitation: reason)
    }

    func lines(since old: Self) -> [String] {
        let dt = time - old.time
        guard dt > 0, sent >= old.sent, bytes >= old.bytes, captured >= old.captured else { return [] }
        let frames = sent - old.sent
        let fps = Int((Double(frames) / dt).rounded())
        let captureFPS = Int((Double(captured - old.captured) / dt).rounded())
        let kbps = Int((Double(bytes - old.bytes) * 0.008 / dt).rounded())
        var encode = "—"
        if let encoded, let previous = old.encoded, encoded > previous,
           let encodeTime, let start = old.encodeTime, encodeTime >= start {
            encode = String(Int(((encodeTime - start) * 1000 / Double(encoded - previous)).rounded()))
        }
        let ping = rtt.map { String(Int(($0 * 1000).rounded())) } ?? "—"
        // Frames in flight can cross sampling boundaries.
        let missed = max(0, captured - old.captured - frames)
        let dimensions = size == "—" ? "Нет размера" : size
        let sentLine = "\(dimensions) · \(fps) FPS · \(kbps) кбит/с\(limitation)"
        return [sentLine, "Захват \(captureFPS) FPS · RTT \(ping) мс · Код. \(encode) мс · ≈\(missed) проп."]
    }

    static func check() throws {
        let old = Self(time: 1, captured: 50, sent: 40, bytes: 100, encoded: 40, encodeTime: 1, rtt: nil, size: "—")
        let now = Self(time: 3, captured: 110, sent: 98, bytes: 500100, encoded: 98, encodeTime: 1.29,
                       rtt: 0.044, size: "1280×720")
        guard now.lines(since: old) == ["1280×720 · 29 FPS · 2000 кбит/с",
                                        "Захват 30 FPS · RTT 44 мс · Код. 5 мс · ≈2 проп."],
              old.lines(since: now).isEmpty else { throw URLError(.badServerResponse) }
    }
}
