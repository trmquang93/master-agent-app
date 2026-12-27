import Foundation
import RustCanvasPushSealed
import UserNotifications

/// The app's delivered notifications, as the app and its notification extension read and remove them.
enum NoteCenter {
    /// Each paired Mac has its own key: the one that opens the note is the sender.
    static func open(_ sealed: String) -> [String: Any]? {
        let keys = Keychain.json("push.keys") as? [[String: Any]] ?? []
        for entry in keys {
            if let text = entry["key"] as? String, let key = Data(base64Encoded: text), let note = SealedNote.open(sealed, key: key) {
                return note
            }
        }
        return nil
    }

    static func told(_ content: UNNotificationContent) -> Told? {
        if let opened = content.userInfo["opened"] as? String,
           let note = (try? JSONSerialization.jsonObject(with: Data(opened.utf8))) as? [String: Any],
           let data = note["data"] as? [String: Any] {
            return Told(data)
        }
        // one the extension did not word
        return (content.userInfo["ma"] as? String).flatMap(open).flatMap(Told.init)
    }

    static func remove(_ rules: [NoteRule], done: @escaping () -> Void) {
        remove(where: { content in told(content).map { t in rules.contains { $0.removes(t) } } ?? false }, done: done)
    }

    static func remove(where stale: @escaping (UNNotificationContent) -> Bool, done: @escaping () -> Void) {
        let center = UNUserNotificationCenter.current()
        center.getDeliveredNotifications { delivered in
            let ids = delivered.filter { stale($0.request.content) }.map(\.request.identifier)
            if ids.isEmpty { return done() }
            center.removeDeliveredNotifications(withIdentifiers: ids)
            // the removal is only queued: one more round trip, so the process is not suspended before it left
            center.getDeliveredNotifications { _ in done() }
        }
    }
}
