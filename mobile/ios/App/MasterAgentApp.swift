import RustCanvasPush
import SwiftUI
import UserNotifications

@main
struct MasterAgentApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var push

    init() {
        #if DEBUG
        // Debug aid: `-relayOnly` leaves the Mac's own addresses alone, to see the way through the relay.
        if ProcessInfo.processInfo.arguments.contains("-relayOnly") { setenv("MA_RELAY_ONLY", "1", 1) }
        // Debug aid: `-sttBase <url>` fetches the dictation models from another host (a failing or resuming test server).
        let args = ProcessInfo.processInfo.arguments
        if let k = args.firstIndex(of: "-sttBase"), k + 1 < args.count { setenv("MA_STT_BASE", args[k + 1], 1) }
        #endif
        // before the first view makes the Rust app, which asks it things at once
        setNative(native: PhoneNative())
        setPad(pad: UIDevice.current.userInterfaceIdiom == .pad)
    }

    var body: some Scene {
        WindowGroup { ContentView() }
    }
}

final class AppDelegate: PushAppDelegate {
    override func application(_ application: UIApplication, didFinishLaunchingWithOptions options: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        let launched = super.application(application, didFinishLaunchingWithOptions: options)
        // after the push plugin took the seat
        UNUserNotificationCenter.current().delegate = FrontNotes.shared
        return launched
    }

    /// The silent push of a Mac whose questions are over, also while the app is closed: their notifications go.
    @objc func application(_ application: UIApplication, didReceiveRemoteNotification userInfo: [AnyHashable: Any],
                           fetchCompletionHandler done: @escaping (UIBackgroundFetchResult) -> Void) {
        guard let sealed = userInfo["ma_clear"] as? String, let note = NoteCenter.open(sealed), let rule = NoteRule(clear: note) else { return done(.noData) }
        NoteCenter.remove([rule]) { DispatchQueue.main.async { done(.newData) } }
    }
}
