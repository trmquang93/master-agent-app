import Foundation
import UserNotifications

/// Words a push on the phone. The Mac seals who needs you with a key only this phone and that Mac hold; the relay and
/// Apple see "A master needs you" and nothing else. Also keeps the relay's ticket for the app.
final class NotificationService: UNNotificationServiceExtension {
    override func didReceive(_ request: UNNotificationRequest, withContentHandler done: @escaping (UNNotificationContent) -> Void) {
        guard let content = request.content.mutableCopy() as? UNMutableNotificationContent else { return done(request.content) }
        if let ticket = content.userInfo["ma_ticket"] as? String {
            Keychain.set("push.ticket", ticket)
            content.sound = nil
            content.interruptionLevel = .passive
            // "Notifications are on" comes again with every new ticket: one is enough
            return NoteCenter.remove(where: { $0.userInfo["ma_ticket"] != nil }) { done(content) }
        }
        guard let sealed = content.userInfo["ma"] as? String, let note = NoteCenter.open(sealed) else { return done(content) }
        let mac = note["mac"] as? [String: Any] ?? [:]
        let master = note["master"] as? [String: Any] ?? [:]
        let macName = mac["name"] as? String ?? "your Mac"
        // a password or code is waited for: a tap opens the app, which the Mac then tells of it
        if note["role"] as? String == "secret" {
            content.title = "A password or code is needed"
            let asker = note["worker"] as? String ?? ""
            content.body = asker.isEmpty ? "On \(macName)" : "Asked by \(asker) · \(macName)"
            return done(content)
        }
        let isMaster = note["role"] as? String == "master"
        let window = master["name"] as? String ?? "A master"
        content.title = "\(window) needs you"
        if note["stop"] as? Bool == true {
            content.title = "\(window) finished"
            // `said`: the Mac put what the master reported where its name goes, which an app without this line shows too
            content.body = note["said"] as? Bool == true ? macName : "The master stopped: read its reply · \(macName)"
        } else if let worker = note["worker"] as? String, !worker.isEmpty, !isMaster {
            content.body = "\(worker) is waiting for an answer · \(macName)"
        } else {
            content.body = "The master has a question for you · \(macName)"
        }
        // what the app opens on a tap
        var data: [String: Any] = [:]
        data["mac"] = mac["id"]
        data["master"] = master["id"]
        data["pane"] = note["pane"]
        data["ask"] = note["ask"]
        data["at"] = note["at"]
        data["stop"] = note["stop"]
        if let json = try? JSONSerialization.data(withJSONObject: ["title": content.title, "body": content.body, "data": data]) {
            content.userInfo["opened"] = String(decoding: json, as: UTF8.self)
        }
        // a kind turned off in the app still arrives, quietly
        let prefs = Keychain.json("push.prefs") as? [String: Any] ?? [:]
        if prefs[isMaster ? "master" : "workers"] as? Bool == false {
            content.sound = nil
            content.interruptionLevel = .passive
        }
        // one notification for a waiting question: what this one replaces, or says is over, goes
        NoteCenter.remove(NoteRule.by(newNote: note)) { done(content) }
    }
}
