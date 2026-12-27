import RustCanvasPush
import UserNotifications

/// The system's notification delegate in place of the push plugin's, which still hears everything: only this one decides
/// what the open app shows. The banner is the system's, so it says what the lock screen says, and a tap opens its pane.
final class FrontNotes: NSObject, UNUserNotificationCenterDelegate {
    static let shared = FrontNotes()
    /// what is on screen, as the app says it (src/lib.rs `sync_front`); main thread
    var front = Front()

    func userNotificationCenter(_ center: UNUserNotificationCenter, willPresent notification: UNNotification,
                                withCompletionHandler done: @escaping (UNNotificationPresentationOptions) -> Void) {
        DispatchQueue.main.async {
            let content = notification.request.content
            let arrival = Arrival(NoteCenter.told(content), ticket: content.userInfo["ma_ticket"] != nil,
                                  quiet: content.interruptionLevel == .passive, front: self.front)
            PushCenter.shared.userNotificationCenter(center, willPresent: notification) { _ in
                switch arrival {
                case .banner: done([.banner, .list, .sound])
                case .listed: done([.list])
                case .nothing: done([])
                }
            }
        }
    }

    func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
                                withCompletionHandler done: @escaping () -> Void) {
        PushCenter.shared.userNotificationCenter(center, didReceive: response, withCompletionHandler: done)
    }
}
