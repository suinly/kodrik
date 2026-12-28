import Foundation

// One call-local goal. Only explicit app preparation can run before delegation.
struct LiveCoordinator {
    var goal = LiveGoal()
    var preparation: String?
    var delegated = false
    private var firstSpeech: TimeInterval?
    private(set) var firstActionMS: Int?
    private var reported = Set<String>()

    mutating func hear(_ text: String, start: Int, end: Int, now: TimeInterval, busy: Bool) -> Bool {
        let continuing = delegated && goal.end > 0 && start <= goal.end + 1500
        if !busy && !delegated && goal.end > 0 && start > goal.end + 2500 { self = Self() }
        if firstSpeech == nil { firstSpeech = now }
        goal.append(text, start: start, end: end, busy: busy || delegated)
        return continuing
    }

    mutating func prepare(_ action: LiveGoal.Preparation, id: UUID) -> Event? {
        guard !delegated, goal.claim(action, for: id) else { return nil }
        preparation = "requested"
        return ["type":"mac_prepare","id":id.uuidString,"action":action.rawValue]
    }

    mutating func decorate(_ request: Event) -> Event {
        delegated = true
        var event = request
        event["live_goal"] = goal.id.uuidString
        event["corrected"] = goal.corrected
        if let action = goal.prepared {
            event["prepared"] = action.rawValue
            event["preparation_state"] = preparation
        }
        return event
    }

    mutating func dispatched(at now: TimeInterval) {
        if let firstSpeech, firstActionMS == nil { firstActionMS = Int(max(0, now - firstSpeech) * 1000) }
    }

    mutating func update(stage: String, delegation: String) -> String? {
        let text: String
        switch stage {
        case "inspected": text = "The requested window was inspected. The task is still in progress."
        case "verify": text = "Input was dispatched. The outcome still needs verification."
        case "guide": text = "A temporary pointer was shown. Nothing was clicked."
        default: return nil
        }
        return reported.insert(delegation + "/" + stage).inserted ? text : nil
    }

    static func check() throws {
        var c = Self()
        _ = c.hear("Открой чат в Telegram", start: 0, end: 100, now: 1, busy: false)
        guard let app = c.goal.directApp, c.prepare(app, id: c.goal.id) != nil,
              c.prepare(app, id: c.goal.id) == nil else { throw URLError(.badURL) }
        c.dispatched(at: 1.125)
        let event = c.decorate(["offset_ms":80])
        guard event["offset_ms"] as? Int == 80, c.firstActionMS == 125,
              c.hear(" с коллегой", start: 100, end: 240, now: 2, busy: true),
              c.update(stage:"click", delegation:"a") == nil,
              c.update(stage:"inspected", delegation:"a") != nil,
              c.update(stage:"inspected", delegation:"a") == nil else { throw URLError(.badURL) }
    }
}
