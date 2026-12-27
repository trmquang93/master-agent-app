import Foundation

/// Which delivered notifications are over. No UIKit and nothing of the system: tests/notes runs it on the Mac.

/// What a notification told of, from its opened note. `ask` and `at` are missing in one an older app worded.
struct Told {
    var mac: String
    var master: String
    var pane: Int
    var ask: String?
    var at: Int64?
    /// a finished turn, not a question
    var stop: Bool

    init?(_ note: [String: Any]) {
        // the sealed note has {"mac":{"id"}}, the data the extension kept has "mac": id
        guard let mac = note["mac"] as? String ?? (note["mac"] as? [String: Any])?["id"] as? String,
              let master = note["master"] as? String ?? (note["master"] as? [String: Any])?["id"] as? String,
              let pane = (note["pane"] as? NSNumber)?.intValue else { return nil }
        self.mac = mac
        self.master = master
        self.pane = pane
        ask = note["ask"] as? String
        at = (note["at"] as? NSNumber)?.int64Value
        stop = note["stop"] as? Bool ?? false
    }
}

/// What of the Macs is on screen, as the app says it: "mac:master:pane" of the question and of the chat being read, and the id of
/// the password or code being asked for.
struct Front {
    var question: String?
    var chat: String?
    var secret: String?

    init(question: String? = nil, chat: String? = nil, secret: String? = nil) {
        (self.question, self.chat, self.secret) = (question, chat, secret)
    }

    init(_ json: [String: Any]) {
        self.init(question: json["question"] as? String, chat: json["chat"] as? String, secret: json["secret"] as? String)
    }

    /// A question is read on its pane's screen, a finished turn in its chat only, a password or code (no window) on its sheet.
    func shows(_ t: Told) -> Bool {
        if t.master.isEmpty { return t.ask != nil && t.ask == secret }
        return "\(t.mac):\(t.master):\(t.pane)" == (t.stop ? chat : question)
    }
}

/// How a notification that arrives while the app is open is shown: `listed` goes to the notification centre with no banner.
enum Arrival: Equatable {
    case banner, listed, nothing

    /// `told` is missing from a note no key opens; `ticket` is the relay's "notifications are on"; `quiet`: a kind turned off.
    init(_ told: Told?, ticket: Bool, quiet: Bool, front: Front) {
        if ticket || told.map(front.shows) == true {
            self = .nothing
        } else {
            self = quiet ? .listed : .banner
        }
    }
}

/// Remove what was told of this Mac (window, pane) no later than `at`, unless `keep` names it: "pane:ask" for a rule of one window,
/// "master:pane:ask" for a rule of the whole Mac.
struct NoteRule {
    var mac: String
    var master: String?
    var pane: Int?
    var keep: Set<String> = []
    var at: Int64?

    init(mac: String, master: String? = nil, pane: Int? = nil, keep: Set<String> = [], at: Int64? = nil) {
        (self.mac, self.master, self.pane, self.keep, self.at) = (mac, master, pane, keep, at)
    }

    /// A rule as the app words it: {"mac", "keep": [..]}.
    init?(_ json: [String: Any]) {
        guard let mac = json["mac"] as? String, let keep = json["keep"] as? [String] else { return nil }
        self.init(mac: mac, keep: Set(keep))
    }

    /// The silent push of a Mac: {"mac":{"id"},"master":{"id"}?,"open":[..],"at"}.
    init?(clear note: [String: Any]) {
        // a question's note names its pane: it is not one
        guard note["pane"] == nil, let mac = (note["mac"] as? [String: Any])?["id"] as? String, let open = note["open"] as? [String] else { return nil }
        self.init(mac: mac, master: (note["master"] as? [String: Any])?["id"] as? String, keep: Set(open), at: (note["at"] as? NSNumber)?.int64Value)
    }

    /// What a new note ends: the older one of its pane and, when it says what still waits in its window, everything else there.
    static func by(newNote note: [String: Any]) -> [NoteRule] {
        guard let new = Told(note) else { return [] }
        var rules = [NoteRule(mac: new.mac, master: new.master, pane: new.pane, at: new.at)]
        if let open = note["open"] as? [String] {
            rules.append(NoteRule(mac: new.mac, master: new.master, keep: Set(open), at: new.at))
        }
        return rules
    }

    func removes(_ t: Told) -> Bool {
        if t.mac != mac || (master != nil && t.master != master) || (pane != nil && t.pane != pane) { return false }
        if let at, let told = t.at, told > at { return false }
        let at = master == nil ? "\(t.master):\(t.pane):" : "\(t.pane):"
        guard let ask = t.ask else { return !keep.contains { $0.hasPrefix(at) } }
        return !keep.contains(at + ask)
    }
}
