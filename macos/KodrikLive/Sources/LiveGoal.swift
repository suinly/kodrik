import Foundation

// One local voice goal. Partial transcripts can only prepare an app or a blank draft.
struct LiveGoal {
    enum Preparation: String {
        case draft, mail, calendar, notes, contacts, reminders, finder, telegram
    }

    let id = UUID()
    private(set) var speech = ""
    private(set) var end = 0
    private(set) var prepared: Preparation?
    private var previewed = false
    private(set) var queried = false
    private(set) var corrected = false

    mutating func append(_ delta: String, start: Int, end: Int, busy: Bool) {
        guard !delta.isEmpty else { return }
        if !busy && self.end > 0 && start > self.end + 2500 { self = LiveGoal() }
        self.end = max(self.end, start, end)
        speech = String((speech + delta).prefix(2048))
        if matches(#"\b(стоп|отмена|передумал[аи]?|хотя нет|лучше в|не надо|не открывай|не создавай|вместо|отмени|не в почте|не сейчас|не нужно|не хочу|never mind|instead|cancel|don't|do not)\b"#) {
            corrected = true
        }
    }

    private func matches(_ pattern: String) -> Bool {
        speech.lowercased().range(of: pattern, options: .regularExpression) != nil
    }

    var canPrepare: Bool { !corrected && prepared == nil && speech.count < 512 }

    var directDraft: Bool {
        canPrepare && matches(#"^\s*(?:(?:кодрик|kodrik|пожалуйста|давай|please)[, ]+)*(?:(?:(?:я )?хочу |давай )?(?:написать|составить|создать|подготовить|напиши|составь|создай|подготовь) (?:новое |электронное )*письмо|(?:i want to )?(?:write|compose|draft) (?:an? )?(?:new )?email)\b"#)
    }

    var directApp: Preparation? {
        guard canPrepare, !speech.contains("?") else { return nil }
        let words = speech.lowercased().split { $0.isWhitespace || ",.!?".contains($0) }
            .drop(while: { ["кодрик", "kodrik", "пожалуйста", "давай", "please", "я", "хочу"].contains($0) })
        guard let verb = words.first,
              ["открой", "открыть", "запусти", "покажи", "найди", "проверь", "напиши",
               "написать", "open", "launch", "show", "find", "check"].contains(verb),
              !matches(#"\b(не|нет|или|кроме|not|or|except)\b"#) else { return nil }
        let rest = words.dropFirst()
        let names = rest.indices.compactMap { i -> Preparation? in
            guard i == rest.startIndex || ["в", "во", "через", "из", "in", "on", "using"].contains(words[i-1])
            else { return nil }
            return Self.application(rest[i])
        }
        return names.count == 1 ? names[0] : nil
    }

    private static func application(_ word: Substring) -> Preparation? {
        switch word {
        case "почта", "почту", "почте", "mail": return .mail
        case "календарь", "календаре", "calendar": return .calendar
        case "заметки", "заметках", "notes": return .notes
        case "контакты", "контактах", "contacts": return .contacts
        case "напоминания", "напоминаниях", "reminders": return .reminders
        case "файндер", "файндере", "finder": return .finder
        case "телеграм", "телеграмм", "телеграме", "телеграмме", "telegram": return .telegram
        default: return nil
        }
    }

    // Only send likely app commands to the fast classifier, once per goal.
    mutating func classification() -> Event? {
        guard canPrepare, !queried, speech.split(whereSeparator: { $0.isWhitespace }).count >= 2,
              matches(#"\b(открой|запусти|покажи|найди|проверь|запиши|добавь|создай|открыть|проверить|open|launch|check|find|create)\b"#),
              matches(#"\b(почт[аеуы]|mail|календар[ьея]|calendar|заметк[уиеах]+|notes|контакт[а-я]*|contacts|напоминани[а-я]*|reminders|finder|файндер|telegram|телеграм[а-я]*)\b"#)
        else { return nil }
        queried = true
        return ["type":"live_intent", "id":id.uuidString, "speech":speech]
    }

    mutating func preview() -> Event? {
        guard !corrected, !previewed, let prepared,
              speech.split(whereSeparator: { $0.isWhitespace }).count >= 6 else { return nil }
        previewed = true
        return ["type":"live_preview", "id":id.uuidString, "speech":speech, "prepared":prepared.rawValue]
    }

    mutating func claim(_ action: Preparation, for token: UUID) -> Bool {
        guard id == token, canPrepare, action != .draft || directDraft else { return false }
        prepared = action
        return true
    }

    static func check() throws {
        for text in ["Открой чат в Телеграме с", "Найди заметку в Заметках про", "Как открыть чат в Telegram?", "Открыть Telegram?", "Не открывай Telegram", "Покажи в Mail или в Notes"] {
            var command = LiveGoal()
            command.append(text, start: 10, end: 100, busy: false)
            let expected: Preparation? = text.hasPrefix("Открой") ? .telegram : text.hasPrefix("Найди") ? .notes : nil
            guard command.directApp == expected else { throw URLError(.badURL) }
        }
        var goal = LiveGoal()
        goal.append("Хочу напи", start: 10, end: 100, busy: false)
        guard !goal.directDraft else { throw URLError(.badURL) }
        goal.append("сать письмо", start: 100, end: 200, busy: false)
        let token = goal.id
        guard goal.directDraft, goal.claim(.draft, for: token) else { throw URLError(.badURL) }
        goal.append(" в поддержку", start: 200, end: 300, busy: true)
        guard !goal.claim(.draft, for: token), goal.speech.hasSuffix("поддержку") else { throw URLError(.badURL) }
        goal.append(" интернет-провайдера", start: 310, end: 330, busy: false)
        guard goal.preview() != nil, goal.preview() == nil else { throw URLError(.badURL) }
        goal.append("Открой календарь", start: 4000, end: 4200, busy: false)
        guard goal.directApp == .calendar, goal.classification() != nil, goal.classification() == nil,
              !goal.claim(.mail, for: token) else { throw URLError(.badURL) }
        goal.append(", хотя нет", start: 4200, end: 4300, busy: false)
        guard !goal.claim(.calendar, for: goal.id) else { throw URLError(.badURL) }
        for text in ["Не хочу написать письмо", "Как написать письмо?", "Он сказал напиши письмо", "Хочу написать письмо, хотя нет"] {
            var negative = LiveGoal()
            negative.append(text, start: 0, end: 1, busy: false)
            guard !negative.directDraft else { throw URLError(.badURL) }
        }
    }
}
